//! DBear's own backup container, `.dbbak`.
//!
//! The format is deliberately simple, documented and versioned so it does not depend on any
//! vendor's private layout. A file is:
//!
//! ```text
//! [0..8)   magic           b"DBBACKUP"
//! [8..12)  format_version  u32 LE
//! [12..20) manifest_offset u64 LE   // absolute offset of the manifest
//!          ... chunk blocks ...      // raw zstd frames, addressed by the manifest
//!          [manifest_offset] u32 LE manifest_len, then `manifest_len` bytes of JSON
//! ```
//!
//! The JSON manifest lists every object (table/view/function/event) with its `CREATE` DDL,
//! column names, trigger DDL and one entry per data chunk. Each chunk entry carries the chunk's
//! absolute offset, compressed/uncompressed lengths and the uppercase-hex SHA-1 of its
//! compressed bytes. Data chunks hold newline-separated SQL value tuples such as
//! `(1, 'a', NULL)`, exactly like the driver dumps them. Format 2 escapes `\`, CR and LF inside
//! each tuple so a multi-line text value stays one row; format 1 archives are still readable.
//!
//! Because chunks are addressed by offset, restoring a subset of objects only decompresses the
//! selected objects' chunks — the rest are skipped without being read or inflated. Writes are
//! sequential (the manifest is appended last and its offset patched into the header), so no
//! second pass or full-file buffering is needed.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use dbear_core::{BackupObjectKind, DriverDialect, ObjectDump};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

/// File magic (`DBBACKUP`).
pub const MAGIC: &[u8; 8] = b"DBBACKUP";
/// The format version this crate writes.
pub const FORMAT_VERSION: u32 = 2;
/// The oldest format version still readable (legacy newline-framed tuples).
const MIN_FORMAT_VERSION: u32 = 1;
/// The user-visible backup version shown in the details pane.
pub const BACKUP_VERSION: &str = "1.0.0";
/// File extension (without the dot) of a backup file.
pub const FILE_EXTENSION: &str = "dbbak";
/// Bytes in the fixed file header (`magic` + `format_version` + `manifest_offset`).
const HEADER_LEN: usize = 20;
/// Uncompressed bytes accumulated per data chunk before a new one starts.
pub const DATA_CHUNK_LIMIT: usize = 4 * 1024 * 1024;
/// Upper bound on a manifest: the DDL of every object in a schema plus its chunk table. A larger
/// declared length is a damaged or hostile file, not a schema DBear wrote — reading it would
/// allocate far more memory than the file can hold.
const MAX_MANIFEST_LEN: u64 = 64 * 1024 * 1024;
/// Upper bound on one chunk's stored and uncompressed size. A chunk normally holds up to
/// [`DATA_CHUNK_LIMIT`] bytes (a single huge tuple may make it larger), so this only rejects a
/// declaration that would make the reader allocate an absurd buffer.
const MAX_CHUNK_LEN: u64 = 128 * 1024 * 1024;
/// zstd compression level. 3 is the library default and already much faster than gzip.
pub const COMPRESSION_LEVEL: i32 = 3;

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("backup I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid backup file: {0}")]
    Format(String),

    #[error("backup JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, BackupError>;

/// The root manifest of an `.dbbak` archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    pub format_version: u32,
    /// The user-visible backup version, e.g. `1.0.0`.
    pub backup_version: String,
    /// The app version that wrote the file.
    pub app_version: String,
    /// The database the objects were read from.
    pub schema: String,
    /// The SQL dialect the objects came from, so an extracted script can use the engine's
    /// foreign-key switches. Older archives default to `Generic` (no switches).
    #[serde(default)]
    pub dialect: DriverDialect,
    pub created_unix: u64,
    #[serde(default)]
    pub comment: String,
    #[serde(default)]
    pub objects: Vec<BackupObjectMeta>,
}

/// One backed-up object and the location of its data chunks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupObjectMeta {
    pub name: String,
    pub kind: BackupObjectKind,
    /// The object's `CREATE` statement.
    pub ddl: String,
    /// The statement that drops a same-named object before the `CREATE`, so an extracted script
    /// can initialise a fresh database (empty for archives written before it was stored).
    #[serde(default)]
    pub drop_ddl: String,
    /// The tables this object's foreign keys reference, used to restore referenced tables first
    /// (empty for archives written before it was stored).
    #[serde(default)]
    pub references: Vec<String>,
    #[serde(default)]
    pub fields: Vec<String>,
    #[serde(default)]
    pub trigger_ddl: Vec<String>,
    #[serde(default)]
    pub row_count: usize,
    #[serde(default)]
    pub chunks: Vec<BackupChunkMeta>,
}

/// Address and integrity data for one zstd-compressed data chunk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupChunkMeta {
    /// Absolute file offset of the compressed bytes.
    pub offset: u64,
    pub uncompressed_len: u32,
    pub compressed_len: u32,
    /// Uppercase-hex SHA-1 of the compressed bytes.
    pub checksum: String,
}

/// A read object: metadata plus its raw value tuples.
#[derive(Debug, Clone)]
pub struct RestoredObject {
    pub name: String,
    pub kind: BackupObjectKind,
    pub ddl: String,
    /// The stored drop statement, empty for archives written before it was recorded.
    pub drop_ddl: String,
    pub fields: Vec<String>,
    pub trigger_ddl: Vec<String>,
    /// Raw value tuples, one per row (may contain newlines inside SQL string literals). Empty for
    /// views/functions/events.
    pub rows: Vec<String>,
}

/// A read archive.
#[derive(Debug, Clone)]
pub struct BackupArchive {
    pub manifest: BackupManifest,
    pub objects: Vec<RestoredObject>,
}

impl RestoredObject {
    /// Convert to the driver's dump type, splitting the stored data back into one tuple per line.
    pub fn to_object_dump(&self) -> ObjectDump {
        ObjectDump {
            name: self.name.clone(),
            kind: self.kind,
            ddl: self.ddl.clone(),
            drop_ddl: self.drop_ddl.clone(),
            references: Vec::new(),
            fields: self.fields.clone(),
            trigger_ddl: self.trigger_ddl.clone(),
            rows: self.rows.clone(),
        }
    }

    /// Consuming version of [`Self::to_object_dump`]: moves the metadata strings and drops the
    /// restored object instead of cloning its DDL/field/trigger lists.
    pub fn into_object_dump(self) -> ObjectDump {
        ObjectDump {
            name: self.name,
            kind: self.kind,
            ddl: self.ddl,
            drop_ddl: self.drop_ddl,
            references: Vec::new(),
            fields: self.fields,
            trigger_ddl: self.trigger_ddl,
            rows: self.rows,
        }
    }
}

impl BackupArchive {
    /// Turn the archive into driver dumps for [`dbear_core::Connection::restore_object`].
    pub fn to_object_dumps(&self) -> Vec<ObjectDump> {
        self.objects
            .iter()
            .map(RestoredObject::to_object_dump)
            .collect()
    }
}

/// A random-access reader over one `.dbbak` file. Opening reads only the manifest; each object's
/// chunks are read and decompressed on demand, so a restore can process one object at a time
/// (bounded memory) and skip the rest entirely.
pub struct BackupReader {
    path: std::path::PathBuf,
    manifest: BackupManifest,
}

impl BackupReader {
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            manifest: read_manifest(path)?,
        })
    }

    pub fn manifest(&self) -> &BackupManifest {
        &self.manifest
    }

    /// Read one object's data, or `None` when the archive has no such object.
    pub fn read_object(
        &self,
        kind: BackupObjectKind,
        name: &str,
    ) -> Result<Option<RestoredObject>> {
        let Some(meta) = self
            .manifest
            .objects
            .iter()
            .find(|object| object.kind == kind && object.name == name)
        else {
            return Ok(None);
        };
        let mut file = File::open(&self.path)?;
        let rows = read_object_data(&mut file, meta, self.manifest.format_version)?;
        Ok(Some(RestoredObject {
            name: meta.name.clone(),
            kind: meta.kind,
            ddl: meta.ddl.clone(),
            drop_ddl: meta.drop_ddl.clone(),
            fields: meta.fields.clone(),
            trigger_ddl: meta.trigger_ddl.clone(),
            rows,
        }))
    }
}

/// An incremental `.dbbak` writer.
///
/// Objects are added one at a time: [`BackupWriter::begin_object`] records the metadata,
/// [`BackupWriter::write_row`] streams value tuples (flushing a compressed chunk whenever the
/// buffer passes [`DATA_CHUNK_LIMIT`]), and [`BackupWriter::end_object`] seals the object.
/// [`BackupWriter::finish`] appends the manifest and patches the header. Memory stays bounded by
/// one chunk regardless of table size, and bytes reach disk as soon as the first rows arrive.
pub struct BackupWriter {
    file: File,
    offset: u64,
    schema: String,
    dialect: DriverDialect,
    comment: String,
    created_unix: u64,
    objects: Vec<BackupObjectMeta>,
    current: Option<ObjectInProgress>,
    finished: bool,
}

struct ObjectInProgress {
    name: String,
    kind: BackupObjectKind,
    ddl: String,
    drop_ddl: String,
    references: Vec<String>,
    fields: Vec<String>,
    trigger_ddl: Vec<String>,
    row_count: usize,
    chunks: Vec<BackupChunkMeta>,
    buffer: String,
}

impl BackupWriter {
    /// Create the file and write its header placeholder.
    pub fn create(
        path: &Path,
        schema: &str,
        dialect: DriverDialect,
        comment: &str,
    ) -> Result<Self> {
        let mut file = File::create(path)?;
        file.write_all(MAGIC)?;
        file.write_all(&FORMAT_VERSION.to_le_bytes())?;
        // Patched by `finish` once the manifest offset is known.
        file.write_all(&0u64.to_le_bytes())?;
        Ok(Self {
            file,
            offset: HEADER_LEN as u64,
            schema: schema.to_string(),
            dialect,
            comment: comment.to_string(),
            created_unix: unix_seconds(),
            objects: Vec::new(),
            current: None,
            finished: false,
        })
    }

    /// Start recording an object. Only its metadata is needed here; rows follow via `write_row`.
    pub fn begin_object(&mut self, object: &ObjectDump) -> Result<()> {
        if self.current.is_some() {
            return Err(BackupError::Format(
                "an object is already in progress".to_string(),
            ));
        }
        self.current = Some(ObjectInProgress {
            name: object.name.clone(),
            kind: object.kind,
            ddl: object.ddl.clone(),
            drop_ddl: object.drop_ddl.clone(),
            references: object.references.clone(),
            fields: object.fields.clone(),
            trigger_ddl: object.trigger_ddl.clone(),
            row_count: 0,
            chunks: Vec::new(),
            buffer: String::new(),
        });
        Ok(())
    }

    /// Append one rendered value tuple, flushing a chunk when the buffer is full. Newlines,
    /// carriage returns and backslashes inside string literals are escaped so the tuple stays one
    /// row in the newline-framed chunk format.
    pub fn write_row(&mut self, tuple: &str) -> Result<()> {
        let escaped = escape_row(tuple);
        let should_flush = {
            let current = self.current.as_ref().ok_or_else(no_object_error)?;
            !current.buffer.is_empty()
                && current.buffer.len() + escaped.len() + 1 > DATA_CHUNK_LIMIT
        };
        if should_flush {
            self.flush_chunk()?;
        }
        let current = self.current.as_mut().ok_or_else(no_object_error)?;
        if !current.buffer.is_empty() {
            current.buffer.push('\n');
        }
        current.buffer.push_str(&escaped);
        current.row_count += 1;
        Ok(())
    }

    /// Seal the current object, flushing its final chunk.
    pub fn end_object(&mut self) -> Result<()> {
        self.flush_chunk()?;
        let current = self.current.take().ok_or_else(no_object_error)?;
        self.objects.push(BackupObjectMeta {
            name: current.name,
            kind: current.kind,
            ddl: current.ddl,
            drop_ddl: current.drop_ddl,
            references: current.references,
            fields: current.fields,
            trigger_ddl: current.trigger_ddl,
            row_count: current.row_count,
            chunks: current.chunks,
        });
        Ok(())
    }

    /// Append the manifest and patch the header offset. Call once, after every object ended.
    pub fn finish(&mut self) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        if self.current.is_some() {
            return Err(BackupError::Format(
                "an object is still in progress".to_string(),
            ));
        }
        let manifest = BackupManifest {
            format_version: FORMAT_VERSION,
            backup_version: BACKUP_VERSION.to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            schema: std::mem::take(&mut self.schema),
            dialect: self.dialect,
            created_unix: self.created_unix,
            comment: std::mem::take(&mut self.comment),
            objects: std::mem::take(&mut self.objects),
        };
        let manifest_json = serde_json::to_vec(&manifest)?;
        let manifest_offset = self.offset;
        self.file
            .write_all(&clamp_u32(manifest_json.len()).to_le_bytes())?;
        self.file.write_all(&manifest_json)?;
        self.file.seek(SeekFrom::Start(12))?;
        self.file.write_all(&manifest_offset.to_le_bytes())?;
        self.file.flush()?;
        self.finished = true;
        Ok(())
    }

    fn flush_chunk(&mut self) -> Result<()> {
        let buffer = match self.current.as_mut() {
            Some(current) if !current.buffer.is_empty() => std::mem::take(&mut current.buffer),
            _ => return Ok(()),
        };
        let compressed = compress(buffer.as_bytes())?;
        let start = self.offset;
        self.file.write_all(&compressed)?;
        self.offset += compressed.len() as u64;
        let chunk = BackupChunkMeta {
            offset: start,
            uncompressed_len: clamp_u32(buffer.len()),
            compressed_len: clamp_u32(compressed.len()),
            checksum: sha1_hex(&compressed),
        };
        if let Some(current) = self.current.as_mut() {
            current.chunks.push(chunk);
        }
        Ok(())
    }
}

fn no_object_error() -> BackupError {
    BackupError::Format("no object in progress".to_string())
}

/// Write an `.dbbak` archive for one schema from fully-materialised objects. Streaming callers
/// should drive [`BackupWriter`] directly instead.
pub fn write_backup(
    path: &Path,
    schema: &str,
    dialect: DriverDialect,
    objects: &[ObjectDump],
    comment: &str,
) -> Result<()> {
    let mut writer = BackupWriter::create(path, schema, dialect, comment)?;
    for object in objects {
        writer.begin_object(object)?;
        for row in &object.rows {
            writer.write_row(row)?;
        }
        writer.end_object()?;
    }
    writer.finish()
}

/// Read only the manifest of an archive (used to list backups without decompressing data).
pub fn read_manifest(path: &Path) -> Result<BackupManifest> {
    let mut file = File::open(path)?;
    read_manifest_from(&mut file)
}

/// Read every object of an archive, decompressing all chunks.
pub fn read_backup(path: &Path) -> Result<BackupArchive> {
    read_backup_selected(path, None)
}

/// Read the selected objects of an archive. `selected` names `(kind, name)` pairs; `None` reads
/// everything. Objects not selected are skipped without reading or decompressing their chunks.
pub fn read_backup_selected(
    path: &Path,
    selected: Option<&[(BackupObjectKind, String)]>,
) -> Result<BackupArchive> {
    let mut file = File::open(path)?;
    let manifest = read_manifest_from(&mut file)?;

    let mut objects = Vec::new();
    for meta in &manifest.objects {
        let wanted = selected.is_none_or(|list| {
            list.iter()
                .any(|(kind, name)| *kind == meta.kind && name == &meta.name)
        });
        if !wanted {
            continue;
        }

        let rows = read_object_data(&mut file, meta, manifest.format_version)?;
        objects.push(RestoredObject {
            name: meta.name.clone(),
            kind: meta.kind,
            ddl: meta.ddl.clone(),
            drop_ddl: meta.drop_ddl.clone(),
            fields: meta.fields.clone(),
            trigger_ddl: meta.trigger_ddl.clone(),
            rows,
        });
    }

    Ok(BackupArchive { manifest, objects })
}

/// Read and decompress every chunk of one object and split it back into rows.
fn read_object_data(
    file: &mut File,
    meta: &BackupObjectMeta,
    format_version: u32,
) -> Result<Vec<String>> {
    let file_len = file.metadata()?.len();
    // Chunk lengths are validated below; reserving up front avoids repeated large reallocations
    // of the joined object text (the sum is bounded by the manifest's chunk count × 128 MiB).
    let capacity = meta
        .chunks
        .iter()
        .fold(0usize, |sum, chunk| {
            sum.saturating_add(u32::from(chunk.uncompressed_len) as usize)
        })
        .saturating_add(meta.chunks.len().saturating_sub(1))
        // Cap the reservation so a malformed manifest cannot force a huge allocation before
        // its chunk bounds are validated below.
        .min(16 * 1024 * 1024);
    let mut data = String::with_capacity(capacity);
    for (index, chunk) in meta.chunks.iter().enumerate() {
        let compressed_len = u64::from(chunk.compressed_len);
        let uncompressed_len = u64::from(chunk.uncompressed_len);
        // Validate the declared bounds before allocating: a chunk must lie inside the file and
        // its uncompressed size must be one a writer could have produced.
        if compressed_len == 0 || compressed_len > MAX_CHUNK_LEN || uncompressed_len > MAX_CHUNK_LEN
        {
            return Err(BackupError::Format(format!(
                "invalid chunk size in {}.{}",
                meta.name, chunk.offset
            )));
        }
        if chunk.offset < HEADER_LEN as u64
            || chunk
                .offset
                .checked_add(compressed_len)
                .is_none_or(|end| end > file_len)
        {
            return Err(BackupError::Format(format!(
                "chunk outside the file in {}.{}",
                meta.name, chunk.offset
            )));
        }
        file.seek(SeekFrom::Start(chunk.offset))?;
        let mut compressed = vec![0u8; compressed_len as usize];
        file.read_exact(&mut compressed)?;
        if sha1_hex(&compressed) != chunk.checksum {
            return Err(BackupError::Format(format!(
                "checksum mismatch in {}.{}",
                meta.name, chunk.offset
            )));
        }
        let bytes = decompress(&compressed, uncompressed_len as usize)?;
        let text = String::from_utf8(bytes)
            .map_err(|_| BackupError::Format(format!("{} data is not UTF-8", meta.name)))?;
        if index > 0 {
            data.push('\n');
        }
        data.push_str(&text);
    }
    if data.is_empty() {
        return Ok(Vec::new());
    }
    if format_version >= 2 {
        Ok(data.split('\n').map(unescape_row).collect())
    } else {
        Ok(data
            .lines()
            .map(str::to_string)
            .filter(|line| !line.trim().is_empty())
            .collect())
    }
}

/// Escape a tuple for the row-per-line chunk framing: literal CR/LF/backslash cannot survive the
/// newline separator, so they are escaped and restored by [`unescape_row`].
fn escape_row(tuple: &str) -> String {
    let mut out = String::with_capacity(tuple.len());
    for character in tuple.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_row(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Render a standalone SQL script for one restored object: its DDL followed by batched
/// `INSERT` statements built from the stored tuples. Used by *Extract SQL*.
///
/// `dialect` supplies the engine's foreign-key switch: a per-table statement is written between
/// the `CREATE` and the `INSERT`s so the rows can load before the tables they reference. Session
/// switches (MySQL, SQLite) are written by the caller around the whole script.
pub fn object_sql(object: &RestoredObject, dialect: DriverDialect) -> String {
    let mut bytes = Vec::new();
    let _ = write_object_sql(object, dialect, &mut bytes);
    String::from_utf8(bytes).unwrap_or_default()
}

/// Streaming counterpart of [`object_sql`]: writes the DDL and batched `INSERT`s straight to `out`
/// so extracting a large table never materializes the whole script string in memory.
pub fn write_object_sql<W: Write>(
    object: &RestoredObject,
    dialect: DriverDialect,
    out: &mut W,
) -> std::io::Result<()> {
    let ddl = object.ddl.trim().trim_end_matches(';').trim_end();
    if !ddl.is_empty() {
        // A script that replaces existing objects must drop them first, exactly like the SQL dump.
        let drop = object_drop_sql(object, dialect);
        if !drop.is_empty() {
            out.write_all(drop.as_bytes())?;
            out.write_all(b";\n")?;
        }
        out.write_all(ddl.as_bytes())?;
        out.write_all(b";\n")?;
    }

    if object.kind == BackupObjectKind::Table
        && let Some(switch) =
            dialect.table_foreign_keys_sql(&dialect.quote_table_name(&object.name), false)
    {
        out.write_all(switch.as_bytes())?;
        out.write_all(b"\n")?;
    }

    if !object.fields.is_empty() {
        let columns = object
            .fields
            .iter()
            .map(|field| dialect.quote_identifier(field))
            .collect::<Vec<_>>()
            .join(", ");
        // The archive is engine-agnostic, so quote with the source engine's own syntax: backticks
        // for a MySQL archive break PostgreSQL (`42601 syntax error at or near "`"`).
        let table = dialect.quote_table_name(&object.name);
        let mut rows = object.rows.iter().filter(|row| !row.trim().is_empty());
        let mut batch: Vec<&String> = Vec::with_capacity(INSERT_BATCH_ROWS);
        loop {
            batch.clear();
            while batch.len() < INSERT_BATCH_ROWS {
                let Some(row) = rows.next() else {
                    break;
                };
                batch.push(row);
            }
            if batch.is_empty() {
                break;
            }
            write!(out, "INSERT INTO {table} ({columns}) VALUES\n")?;
            for (index, row) in batch.iter().enumerate() {
                if index > 0 {
                    out.write_all(b",\n")?;
                }
                out.write_all(row.as_bytes())?;
            }
            out.write_all(b"\n;\n")?;
            if batch.len() < INSERT_BATCH_ROWS {
                break;
            }
        }
    }
    Ok(())
}

/// Rows per `INSERT` statement in [`object_sql`].
pub const INSERT_BATCH_ROWS: usize = 500;

/// The tables a `CREATE TABLE` statement references, read from its `REFERENCES` clauses. Used to
/// order a restore when the archive was written before references were stored. Best effort: a
/// comment mentioning `REFERENCES` could add a bogus name, which only affects ordering.
pub fn references_of(ddl: &str) -> Vec<String> {
    let upper = ddl.to_ascii_uppercase();
    let mut references: Vec<String> = Vec::new();
    let mut from = 0;
    while let Some(offset) = upper[from..].find("REFERENCES") {
        let at = from + offset + "REFERENCES".len();
        if let Some(name) = read_reference_name(&ddl[at..])
            && !references
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&name))
        {
            references.push(name);
        }
        from = at;
    }
    references
}

/// Read the identifier that follows `REFERENCES`: bare, `"quoted"`, `` `quoted` `` or `[quoted]`,
/// including a dotted `schema.table` chain.
fn read_reference_name(rest: &str) -> Option<String> {
    let mut name = String::new();
    let mut closer: Option<char> = None;
    for character in rest.trim_start().chars() {
        match closer {
            Some(close) => {
                name.push(character);
                if character == close {
                    closer = None;
                }
            }
            None => match character {
                '"' => {
                    name.push(character);
                    closer = Some('"');
                }
                '`' => {
                    name.push(character);
                    closer = Some('`');
                }
                '[' => {
                    name.push(character);
                    closer = Some(']');
                }
                c if c.is_whitespace() || c == '(' || c == ';' || c == ',' => break,
                c => name.push(c),
            },
        }
    }
    let name = name.trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// The drop statement an extracted script writes ahead of an object's DDL: the one stored in the
/// archive, or — for archives written before it was recorded — a `DROP … IF EXISTS` derived from
/// the object's kind.
fn object_drop_sql(object: &RestoredObject, dialect: DriverDialect) -> String {
    let stored = object.drop_ddl.trim().trim_end_matches(';').trim_end();
    if !stored.is_empty() {
        // Archives written before PostgreSQL drops gained `CASCADE` stored the plain form; a
        // re-import must be able to replace objects other tables/views depend on.
        let upper = stored.to_ascii_uppercase();
        if dialect == DriverDialect::Postgres
            && (upper.starts_with("DROP TABLE IF EXISTS")
                || upper.starts_with("DROP VIEW IF EXISTS"))
            && !upper.contains(" CASCADE")
        {
            return format!("{stored} CASCADE");
        }
        return stored.to_string();
    }
    let upper = object.ddl.to_ascii_uppercase();
    let verb = match object.kind {
        BackupObjectKind::Table => "TABLE",
        BackupObjectKind::View => "VIEW",
        BackupObjectKind::Event => "EVENT",
        BackupObjectKind::Function => {
            if upper.contains(" PROCEDURE") {
                "PROCEDURE"
            } else {
                "FUNCTION"
            }
        }
    };
    let name = object
        .name
        .split('.')
        .map(|part| dialect.quote_identifier(part))
        .collect::<Vec<_>>()
        .join(".");
    format!("DROP {verb} IF EXISTS {name}")
}

fn read_manifest_from(file: &mut File) -> Result<BackupManifest> {
    let file_len = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let mut header = [0u8; HEADER_LEN];
    file.read_exact(&mut header)?;
    if &header[..8] != MAGIC {
        return Err(BackupError::Format("not a DBear backup".to_string()));
    }
    let version = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    if !(MIN_FORMAT_VERSION..=FORMAT_VERSION).contains(&version) {
        return Err(BackupError::Format(format!(
            "unsupported backup format version {version}"
        )));
    }
    let manifest_offset = u64::from_le_bytes([
        header[12], header[13], header[14], header[15], header[16], header[17], header[18],
        header[19],
    ]);
    // The manifest sits after the header and must fit in the file with its length prefix. Both
    // bounds are checked before allocating, so a corrupted offset/length cannot make the reader
    // seek arbitrarily or reserve an enormous buffer.
    let in_file = |end: u64| end <= file_len;
    if manifest_offset < HEADER_LEN as u64 || !manifest_offset.checked_add(4).is_some_and(in_file) {
        return Err(BackupError::Format(
            "manifest offset is outside the file".to_string(),
        ));
    }

    file.seek(SeekFrom::Start(manifest_offset))?;
    let mut length = [0u8; 4];
    file.read_exact(&mut length)?;
    let manifest_len = u64::from(u32::from_le_bytes(length));
    if manifest_len > MAX_MANIFEST_LEN
        || !manifest_offset
            .checked_add(4)
            .and_then(|start| start.checked_add(manifest_len))
            .is_some_and(in_file)
    {
        return Err(BackupError::Format(format!(
            "manifest length {manifest_len} exceeds the file"
        )));
    }
    let mut manifest_json = vec![0u8; manifest_len as usize];
    file.read_exact(&mut manifest_json)?;
    let mut manifest: BackupManifest = serde_json::from_slice(&manifest_json)?;
    // The header is authoritative for the data framing version.
    manifest.format_version = version;
    Ok(manifest)
}

/// Split rendered tuples into chunks of roughly [`DATA_CHUNK_LIMIT`] uncompressed bytes, one
/// tuple per line. A single very large tuple still forms a chunk on its own.
#[cfg(test)]
fn data_chunks(rows: &[String]) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    for row in rows {
        let extra = if current.is_empty() { 0 } else { 1 };
        if !current.is_empty() && current.len() + extra + row.len() > DATA_CHUNK_LIMIT {
            chunks.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(row);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn compress(data: &[u8]) -> Result<Vec<u8>> {
    zstd::bulk::compress(data, COMPRESSION_LEVEL).map_err(BackupError::Io)
}

fn decompress(data: &[u8], capacity: usize) -> Result<Vec<u8>> {
    zstd::bulk::decompress(data, capacity).map_err(BackupError::Io)
}

fn sha1_hex(data: &[u8]) -> String {
    let digest = Sha1::digest(data);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02X}"));
    }
    out
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

/// Clamp a length to `u32`; a single chunk never approaches 4 GiB in practice.
fn clamp_u32(value: usize) -> u32 {
    value.min(u32::MAX as usize) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path() -> std::path::PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("dbear-dbbak-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(format!("test.{FILE_EXTENSION}"))
    }

    fn sample_objects() -> Vec<ObjectDump> {
        vec![
            ObjectDump {
                name: "users".to_string(),
                kind: BackupObjectKind::Table,
                ddl: "CREATE TABLE `users` (\n  `id` int NOT NULL,\n  `name` varchar(20)\n)"
                    .to_string(),
                drop_ddl: "DROP TABLE IF EXISTS `users`".to_string(),
                references: Vec::new(),
                fields: vec!["id".to_string(), "name".to_string()],
                trigger_ddl: vec![
                    "CREATE TRIGGER `t` BEFORE INSERT ON `users` FOR EACH ROW SET @x = 1"
                        .to_string(),
                ],
                rows: vec![
                    "(1, 'a')".to_string(),
                    "(2, NULL)".to_string(),
                    "(3, 'c\\\\d')".to_string(),
                ],
            },
            ObjectDump {
                name: "active_users".to_string(),
                kind: BackupObjectKind::View,
                ddl: "CREATE VIEW `active_users` AS SELECT * FROM `users`".to_string(),
                drop_ddl: "DROP VIEW IF EXISTS `active_users`".to_string(),
                references: Vec::new(),
                fields: Vec::new(),
                trigger_ddl: Vec::new(),
                rows: Vec::new(),
            },
        ]
    }

    #[test]
    fn extracted_sql_drops_before_create() {
        let object = sample_objects().remove(0);
        let restored = RestoredObject {
            name: object.name,
            kind: object.kind,
            ddl: object.ddl,
            drop_ddl: object.drop_ddl,
            fields: object.fields,
            trigger_ddl: object.trigger_ddl,
            rows: Vec::new(),
        };
        let sql = object_sql(&restored, DriverDialect::Mysql);
        let drop_at = sql.find("DROP TABLE IF EXISTS `users`").expect("drop");
        let create_at = sql.find("CREATE TABLE `users`").expect("create");
        assert!(drop_at < create_at, "drop must precede create:\n{sql}");
    }

    #[test]
    fn streamed_object_sql_matches_in_memory_string() {
        let object = sample_objects().remove(0);
        let restored = RestoredObject {
            name: object.name,
            kind: object.kind,
            ddl: object.ddl,
            drop_ddl: object.drop_ddl,
            fields: object.fields,
            trigger_ddl: object.trigger_ddl,
            rows: object.rows,
        };
        let expected = object_sql(&restored, DriverDialect::Mysql);
        let mut streamed = Vec::new();
        write_object_sql(&restored, DriverDialect::Mysql, &mut streamed).unwrap();
        assert_eq!(String::from_utf8(streamed).unwrap(), expected);
    }

    /// An archive written before `drop_ddl` was stored still extracts a usable script: the drop is
    /// derived from the object's kind.
    #[test]
    fn extracted_sql_derives_a_missing_drop() {
        let restored = RestoredObject {
            name: "dbo.users".to_string(),
            kind: BackupObjectKind::Table,
            ddl: "CREATE TABLE [dbo].[users] ([id] int)".to_string(),
            drop_ddl: String::new(),
            fields: Vec::new(),
            trigger_ddl: Vec::new(),
            rows: Vec::new(),
        };
        let sql = object_sql(&restored, DriverDialect::Mysql);
        assert!(
            sql.starts_with("DROP TABLE IF EXISTS `dbo`.`users`;"),
            "unexpected script:\n{sql}"
        );
    }

    /// PostgreSQL and SQL Server switch foreign-key checks off per table, between the `CREATE`
    /// and the `INSERT`s, so rows may load before the tables they reference.
    #[test]
    fn extracted_sql_disables_foreign_keys_per_table() {
        let restored = RestoredObject {
            name: "public.users".to_string(),
            kind: BackupObjectKind::Table,
            ddl: "CREATE TABLE \"public\".\"users\" (id int)".to_string(),
            drop_ddl: String::new(),
            fields: vec!["id".to_string()],
            trigger_ddl: Vec::new(),
            rows: vec!["(1)".to_string()],
        };
        let sql = object_sql(&restored, DriverDialect::Postgres);
        let disable = sql
            .find("ALTER TABLE \"public\".\"users\" DISABLE TRIGGER ALL;")
            .expect("per-table foreign-key switch");
        let insert = sql
            .find("INSERT INTO \"public\".\"users\" (\"id\")")
            .expect("insert");
        assert!(
            disable < insert,
            "foreign-key checks must be off before the rows load:\n{sql}"
        );
        assert!(
            !sql.contains('`'),
            "a PostgreSQL script must not use MySQL backticks:\n{sql}"
        );
    }

    /// Older archives do not store references; the DDL parser still sees them so a restore can
    /// put the referenced tables first.
    #[test]
    fn parses_references_from_ddl() {
        let ddl = "CREATE TABLE \"public\".\"child\" (\n  CONSTRAINT \"fk\" FOREIGN KEY (\"p\") \
                   REFERENCES \"public\".\"parent\" (\"id\")\n)";
        assert_eq!(references_of(ddl), vec!["\"public\".\"parent\""]);
        assert_eq!(
            references_of("CREATE TABLE [dbo].[c] (id int REFERENCES [dbo].[p] (id))"),
            vec!["[dbo].[p]"]
        );
        assert!(references_of("CREATE TABLE t (id int)").is_empty());
    }

    #[test]
    fn round_trips_an_archive() {
        let path = temp_path();
        write_backup(
            &path,
            "demo",
            DriverDialect::Mysql,
            &sample_objects(),
            "hello",
        )
        .unwrap();

        let manifest = read_manifest(&path).unwrap();
        assert_eq!(manifest.format_version, FORMAT_VERSION);
        assert_eq!(manifest.schema, "demo");
        assert_eq!(manifest.comment, "hello");
        assert_eq!(manifest.objects.len(), 2);
        assert_eq!(manifest.objects[0].kind, BackupObjectKind::Table);
        assert_eq!(manifest.objects[0].row_count, 3);
        assert_eq!(manifest.objects[1].kind, BackupObjectKind::View);

        let archive = read_backup(&path).unwrap();
        assert_eq!(archive.objects.len(), 2);
        assert_eq!(archive.objects[0].name, "users");
        assert_eq!(archive.objects[0].kind, BackupObjectKind::Table);
        assert_eq!(
            archive.objects[0]
                .rows
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["(1, 'a')", "(2, NULL)", "(3, 'c\\\\d')"]
        );
        assert_eq!(archive.objects[0].trigger_ddl.len(), 1);
        assert_eq!(archive.objects[1].kind, BackupObjectKind::View);
        assert!(archive.objects[1].rows.is_empty());

        let dumps = archive.to_object_dumps();
        assert_eq!(dumps[0].rows.len(), 3);

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn multiline_values_survive_the_round_trip() {
        let path = temp_path();
        let rows = vec![
            "(1, 'line1\nline2')".to_string(),
            "(2, 'cr\r\nback\\\\slash')".to_string(),
        ];
        let mut object = sample_objects().remove(0);
        object.rows = rows.clone();
        write_backup(&path, "demo", DriverDialect::Mysql, &[object], "").unwrap();
        let archive = read_backup(&path).unwrap();
        assert_eq!(archive.objects[0].rows, rows);
        assert_eq!(archive.objects[0].to_object_dump().rows, rows);
        let sql = object_sql(&archive.objects[0], DriverDialect::Mysql);
        assert!(sql.contains("'line1\nline2'"));
        assert!(sql.contains("'cr\r\nback\\\\slash'"));
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn reads_legacy_v1_newline_framed_archive() {
        let path = temp_path();
        let data = "(1, 'a')\n(2, 'b')";
        let compressed = compress(data.as_bytes()).unwrap();
        let manifest = serde_json::json!({
            "format_version": 1,
            "backup_version": BACKUP_VERSION,
            "app_version": "test",
            "schema": "demo",
            "created_unix": 0,
            "objects": [{
                "name": "users",
                "kind": "table",
                "ddl": "CREATE TABLE users (id int)",
                "chunks": [{
                    "offset": HEADER_LEN,
                    "uncompressed_len": data.len(),
                    "compressed_len": compressed.len(),
                    "checksum": sha1_hex(&compressed),
                }],
            }],
        });
        let json = serde_json::to_vec(&manifest).unwrap();
        let manifest_offset = HEADER_LEN as u64 + compressed.len() as u64;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&manifest_offset.to_le_bytes());
        bytes.extend_from_slice(&compressed);
        bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&json);
        std::fs::write(&path, bytes).unwrap();
        let archive = read_backup(&path).unwrap();
        assert_eq!(archive.objects[0].rows, vec!["(1, 'a')", "(2, 'b')"]);
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn streaming_writer_round_trips() {
        let path = temp_path();
        {
            let mut writer =
                BackupWriter::create(&path, "demo", DriverDialect::Mysql, "streamed").unwrap();
            for object in sample_objects() {
                writer.begin_object(&object).unwrap();
                for row in &object.rows {
                    writer.write_row(row).unwrap();
                }
                writer.end_object().unwrap();
            }
            writer.finish().unwrap();
        }

        let archive = read_backup(&path).unwrap();
        assert_eq!(archive.manifest.comment, "streamed");
        assert_eq!(archive.manifest.objects[0].row_count, 3);
        assert_eq!(archive.objects.len(), 2);
        assert_eq!(archive.objects[0].rows.len(), 3);

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn reads_a_selected_subset() {
        let path = temp_path();
        write_backup(&path, "demo", DriverDialect::Mysql, &sample_objects(), "").unwrap();

        let selected = vec![(BackupObjectKind::View, "active_users".to_string())];
        let archive = read_backup_selected(&path, Some(&selected)).unwrap();
        assert_eq!(archive.objects.len(), 1);
        assert_eq!(archive.objects[0].name, "active_users");

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn reader_reads_one_object_on_demand() {
        let path = temp_path();
        write_backup(&path, "demo", DriverDialect::Mysql, &sample_objects(), "").unwrap();

        let reader = BackupReader::open(&path).unwrap();
        assert_eq!(reader.manifest().objects.len(), 2);

        let users = reader
            .read_object(BackupObjectKind::Table, "users")
            .unwrap()
            .expect("users");
        assert_eq!(users.rows.len(), 3);
        assert_eq!(users.to_object_dump().rows.len(), 3);

        assert!(
            reader
                .read_object(BackupObjectKind::Table, "missing")
                .unwrap()
                .is_none()
        );

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn chunks_large_data() {
        // 8 MiB of tuples must split into at least two chunks.
        let row = format!("({}, '{}')", 1, "x".repeat(1024));
        let rows: Vec<String> = std::iter::repeat_n(row, 8 * 1024).collect();
        let chunks = data_chunks(&rows);
        assert!(chunks.len() >= 2, "got {} chunks", chunks.len());
        assert_eq!(
            chunks
                .iter()
                .map(|chunk| chunk.lines().count())
                .sum::<usize>(),
            rows.len()
        );
    }

    #[test]
    fn checksums_are_sha1_hex() {
        let path = temp_path();
        write_backup(&path, "demo", DriverDialect::Mysql, &sample_objects(), "").unwrap();
        let manifest = read_manifest(&path).unwrap();
        for object in &manifest.objects {
            for chunk in &object.chunks {
                assert_eq!(chunk.checksum.len(), 40);
                assert!(chunk.checksum.chars().all(|c| c.is_ascii_hexdigit()));
            }
        }
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn rejects_a_foreign_file() {
        let path = temp_path();
        std::fs::write(&path, b"not a backup at all........").unwrap();
        assert!(read_manifest(&path).is_err());
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    /// Write a syntactically valid archive header plus `manifest`, with no data chunks.
    fn raw_archive(path: &std::path::Path, manifest: &serde_json::Value) {
        let json = serde_json::to_vec(manifest).unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        bytes.extend_from_slice(&(HEADER_LEN as u64).to_le_bytes());
        bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&json);
        std::fs::write(path, bytes).unwrap();
    }

    fn archive_with_chunk(chunk: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "format_version": FORMAT_VERSION,
            "backup_version": BACKUP_VERSION,
            "app_version": "test",
            "schema": "demo",
            "created_unix": 0,
            "objects": [{
                "name": "users",
                "kind": "table",
                "ddl": "CREATE TABLE users (id int)",
                "chunks": [chunk],
            }],
        })
    }

    /// A manifest that points outside the file is rejected instead of being trusted.
    #[test]
    fn rejects_a_manifest_outside_the_file() {
        let path = temp_path();
        let manifest = archive_with_chunk(serde_json::json!({
            "offset": 20,
            "uncompressed_len": 1,
            "compressed_len": 1,
            "checksum": "00",
        }));

        // An offset near `u64::MAX` must not overflow the bounds check (and must not panic).
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        bytes.extend_from_slice(&u64::MAX.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        assert!(read_manifest(&path).is_err());

        // A declared length larger than the file must not be allocated.
        raw_archive(&path, &manifest);
        let mut bytes = std::fs::read(&path).unwrap();
        let len_start = HEADER_LEN;
        bytes[len_start..len_start + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        assert!(read_manifest(&path).is_err());

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    /// A chunk's declared sizes and offset are bounds-checked before anything is allocated, so a
    /// corrupted or hostile archive cannot reserve a huge buffer or read outside the file.
    #[test]
    fn rejects_a_chunk_outside_the_file_or_oversized() {
        let cases = [
            // Past the end of the file.
            serde_json::json!({ "offset": 1_000_000, "uncompressed_len": 1, "compressed_len": 1, "checksum": "00" }),
            // A zero-length chunk cannot be decompressed.
            serde_json::json!({ "offset": 20, "uncompressed_len": 1, "compressed_len": 0, "checksum": "00" }),
            // An uncompressed size far above what a writer produces.
            serde_json::json!({ "offset": 20, "uncompressed_len": u32::MAX, "compressed_len": 1, "checksum": "00" }),
        ];
        for chunk in cases {
            let path = temp_path();
            raw_archive(&path, &archive_with_chunk(chunk.clone()));
            let error = read_backup(&path).expect_err("a hostile chunk must be rejected");
            assert!(
                matches!(error, BackupError::Format(_)),
                "unexpected error for {chunk}: {error}"
            );
            std::fs::remove_dir_all(path.parent().unwrap()).ok();
        }
    }
}
