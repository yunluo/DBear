use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, Generate, KeyInit};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};

use crate::{ConfigError, ConfigResult};

const SECRETS_FILE: &str = "secrets.json";
const KEY_FILE: &str = "secret.key";
const SECRETS_VERSION: u32 = 1;
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
/// Magic prefix of a key file whose key is wrapped in a Windows DPAPI blob. A file without the
/// prefix is either the historical raw 32-byte key (migrated on load) or not a key at all.
const KEY_MAGIC: &[u8] = b"DBEARKEY2";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SecretsFile {
    version: u32,
    #[serde(default)]
    secrets: BTreeMap<String, String>,
}

pub(crate) fn load(root: &Path) -> ConfigResult<BTreeMap<String, String>> {
    let path = root.join(SECRETS_FILE);
    if !path.exists() {
        return Ok(BTreeMap::new());
    }

    let contents = fs::read_to_string(path)?;
    let file: SecretsFile = serde_json::from_str(&contents)?;
    let cipher = cipher_for(root)?;

    let mut secrets = BTreeMap::new();
    for (id, encoded) in file.secrets {
        if let Some(password) = decrypt(&cipher, &encoded) {
            secrets.insert(id, password);
        }
    }

    Ok(secrets)
}

pub(crate) fn save(root: &Path, secrets: &BTreeMap<String, String>) -> ConfigResult<()> {
    fs::create_dir_all(root)?;
    let cipher = cipher_for(root)?;

    let mut encoded = BTreeMap::new();
    for (id, password) in secrets {
        encoded.insert(id.clone(), encrypt(&cipher, password)?);
    }

    let file = SecretsFile {
        version: SECRETS_VERSION,
        secrets: encoded,
    };
    let contents = serde_json::to_string_pretty(&file)?;
    let path = root.join(SECRETS_FILE);
    crate::write_atomic(&path, contents.as_bytes())?;
    restrict_permissions(&path);
    Ok(())
}

/// Prefix marking a protected profile field stored in `connections.json`.
pub(crate) const FIELD_PREFIX: &str = "enc:v1:";

/// Encrypt one profile field (a tunnel password, the wallet password, an ODBC connection string)
/// before it is written to `connections.json`.
pub(crate) fn protect_field(root: &Path, plaintext: &str) -> ConfigResult<String> {
    let cipher = cipher_for(root)?;
    Ok(format!("{FIELD_PREFIX}{}", encrypt(&cipher, plaintext)?))
}

/// Decrypt one profile field. `Ok(None)` when the value is plain (a legacy profile); an error when
/// it carries the prefix but cannot be decrypted (a lost key or a damaged file).
pub(crate) fn unprotect_field(root: &Path, value: &str) -> ConfigResult<Option<String>> {
    let Some(token) = value.strip_prefix(FIELD_PREFIX) else {
        return Ok(None);
    };
    let cipher = cipher_for(root)?;
    decrypt(&cipher, token).map(Some).ok_or(ConfigError::Crypto)
}

fn cipher_for(root: &Path) -> ConfigResult<XChaCha20Poly1305> {
    let key = load_or_create_key(root)?;
    XChaCha20Poly1305::new_from_slice(&key).map_err(|_| ConfigError::Crypto)
}

fn load_or_create_key(root: &Path) -> ConfigResult<Vec<u8>> {
    let path = root.join(KEY_FILE);
    if path.exists() {
        let stored = fs::read(&path)?;
        let key = unwrap_key(&stored)?;
        // Re-apply the mode on every load: a key written by an older build (or copied in) may
        // still be group/world readable.
        restrict_permissions(&path);
        // Migrate the historical raw key to the wrapped format, so it is bound to this Windows
        // account instead of sitting next to the ciphertext as plain bytes. A failed migration
        // must not stop decryption: the raw key is still valid.
        #[cfg(windows)]
        if !stored.starts_with(KEY_MAGIC) {
            let _ = crate::write_atomic(&path, &wrap_key(&key));
            restrict_permissions(&path);
        }
        return Ok(key);
    }

    fs::create_dir_all(root)?;
    let key = Key::generate();
    let bytes = key.as_slice().to_vec();
    crate::write_atomic(&path, &wrap_key(&bytes))?;
    restrict_permissions(&path);
    Ok(bytes)
}

/// The on-disk form of a key: the DPAPI-wrapped blob on Windows, the raw key elsewhere (where
/// only the file's mode protects it).
fn wrap_key(key: &[u8]) -> Vec<u8> {
    #[cfg(windows)]
    if let Some(blob) = dpapi::protect(key) {
        let mut wrapped = KEY_MAGIC.to_vec();
        wrapped.extend_from_slice(&blob);
        return wrapped;
    }
    key.to_vec()
}

/// The key inside a key file. A wrapped key can only be unwrapped by the Windows account that
/// created it on the machine that created it; that is the point, so a failure is reported instead
/// of replacing the key (which would make every stored secret unrecoverable).
fn unwrap_key(stored: &[u8]) -> ConfigResult<Vec<u8>> {
    if let Some(blob) = stored.strip_prefix(KEY_MAGIC) {
        #[cfg(windows)]
        {
            return dpapi::unprotect(blob)
                .filter(|key| key.len() == KEY_LEN)
                .ok_or(ConfigError::KeyLocked);
        }
        #[cfg(not(windows))]
        {
            let _ = blob;
            return Err(ConfigError::KeyLocked);
        }
    }
    // The historical format: the raw key, also still readable on Windows so an existing
    // installation keeps its saved passwords across the migration.
    if stored.len() == KEY_LEN {
        return Ok(stored.to_vec());
    }
    Err(ConfigError::Crypto)
}

/// Windows DPAPI (`CryptProtectData`/`CryptUnprotectData`), user scope: Windows derives the
/// wrapping key from the logged-in account, so a copied key file cannot be unwrapped by another
/// user or on another machine.
#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;
    use std::ptr;

    /// The Win32 `DATA_BLOB` (`cbData` + `pbData`).
    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    /// `CRYPTPROTECT_UI_FORBIDDEN`: never show a UI prompt from a background call.
    const UI_FORBIDDEN: u32 = 0x1;

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            description: *const u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            data_in: *const DataBlob,
            description: *mut *mut u16,
            entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    pub(super) fn protect(plaintext: &[u8]) -> Option<Vec<u8>> {
        transform(plaintext, true)
    }

    pub(super) fn unprotect(wrapped: &[u8]) -> Option<Vec<u8>> {
        transform(wrapped, false)
    }

    /// One DPAPI call. The output blob is allocated by the API and freed here with `LocalFree`.
    fn transform(input: &[u8], protect: bool) -> Option<Vec<u8>> {
        let Ok(len) = u32::try_from(input.len()) else {
            return None;
        };
        let data_in = DataBlob {
            cb_data: len,
            // The API only reads through this pointer; the cast mirrors the Win32 signature.
            pb_data: input.as_ptr() as *mut u8,
        };
        let mut data_out = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        // SAFETY: `data_in` points at `input` for the whole call, the optional out-parameters are
        // null, and `data_out` is only read after the call reports success.
        let ok = unsafe {
            if protect {
                CryptProtectData(
                    &data_in,
                    ptr::null(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    UI_FORBIDDEN,
                    &mut data_out,
                )
            } else {
                CryptUnprotectData(
                    &data_in,
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    UI_FORBIDDEN,
                    &mut data_out,
                )
            }
        };
        if ok == 0 || data_out.pb_data.is_null() {
            return None;
        }
        // SAFETY: on success the API returned `cb_data` initialised bytes at `pb_data`.
        let bytes =
            unsafe { std::slice::from_raw_parts(data_out.pb_data, data_out.cb_data as usize) }
                .to_vec();
        // SAFETY: the buffer came from the API's local allocator and must be freed exactly once.
        unsafe { LocalFree(data_out.pb_data as *mut c_void) };
        Some(bytes)
    }
}

fn encrypt(cipher: &XChaCha20Poly1305, plaintext: &str) -> ConfigResult<String> {
    let nonce = XNonce::generate();
    let mut blob = nonce.as_slice().to_vec();
    let ciphertext = cipher
        .encrypt(&nonce, plaintext.as_bytes())
        .map_err(|_| ConfigError::Crypto)?;
    blob.extend_from_slice(&ciphertext);
    Ok(STANDARD.encode(blob))
}

fn decrypt(cipher: &XChaCha20Poly1305, encoded: &str) -> Option<String> {
    let blob = STANDARD.decode(encoded).ok()?;
    if blob.len() <= NONCE_LEN {
        return None;
    }

    let nonce = XNonce::try_from(&blob[..NONCE_LEN]).ok()?;
    let plaintext = cipher.decrypt(&nonce, &blob[NONCE_LEN..]).ok()?;
    String::from_utf8(plaintext).ok()
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;

    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_secrets_and_encrypts_plaintext() {
        let root = std::env::temp_dir().join(format!("dbear-secrets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        let mut secrets = BTreeMap::new();
        secrets.insert("conn-1".to_string(), "s3cr3t".to_string());

        save(&root, &secrets).expect("save");
        let raw = fs::read_to_string(root.join(SECRETS_FILE)).expect("read");
        assert!(!raw.contains("s3cr3t"));

        let loaded = load(&root).expect("load");
        assert_eq!(loaded, secrets);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn protected_profile_fields_round_trip_and_are_marked() {
        let root = std::env::temp_dir().join(format!("dbear-fields-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        let token = protect_field(&root, "wallet-pass").expect("protect");
        assert!(token.starts_with(FIELD_PREFIX));
        assert!(!token.contains("wallet-pass"));
        assert_eq!(
            unprotect_field(&root, &token)
                .expect("unprotect")
                .as_deref(),
            Some("wallet-pass")
        );
        // A legacy plain value is not treated as protected.
        assert_eq!(unprotect_field(&root, "plain").expect("plain"), None);

        let _ = fs::remove_dir_all(&root);
    }

    /// The key file never carries the raw key on Windows: a fresh one is wrapped with DPAPI, so
    /// copying the directory to another account or machine does not expose the saved passwords.
    #[cfg(windows)]
    #[test]
    fn a_new_key_file_is_dpapi_wrapped() {
        let root = std::env::temp_dir().join(format!("dbear-keywrap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        let key = load_or_create_key(&root).expect("create");
        assert_eq!(key.len(), KEY_LEN);
        let stored = fs::read(root.join(KEY_FILE)).expect("read");
        assert!(stored.starts_with(KEY_MAGIC));
        assert_ne!(stored, key);
        assert_eq!(load_or_create_key(&root).expect("reload"), key);

        let _ = fs::remove_dir_all(&root);
    }

    /// A key file written before the wrapping (the raw 32 bytes) still opens, and is rewritten in
    /// the wrapped form on load without changing the key itself.
    #[cfg(windows)]
    #[test]
    fn a_raw_key_file_is_migrated_to_the_wrapped_format() {
        let root = std::env::temp_dir().join(format!("dbear-keymigrate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("mkdir");
        let raw = [7u8; KEY_LEN];
        fs::write(root.join(KEY_FILE), raw).expect("write");

        assert_eq!(load_or_create_key(&root).expect("legacy key"), raw.to_vec());
        let stored = fs::read(root.join(KEY_FILE)).expect("read");
        assert!(stored.starts_with(KEY_MAGIC));
        // The migrated file still yields the same key.
        assert_eq!(
            load_or_create_key(&root).expect("migrated key"),
            raw.to_vec()
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// A key that cannot be unwrapped is an error, and the file is left untouched: regenerating it
    /// would silently orphan every secret encrypted with the old key.
    #[test]
    fn an_unreadable_key_is_rejected_and_not_replaced() {
        let root = std::env::temp_dir().join(format!("dbear-keybad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("mkdir");

        let mut foreign = KEY_MAGIC.to_vec();
        foreign.extend_from_slice(b"not a dpapi blob");
        fs::write(root.join(KEY_FILE), &foreign).expect("write");
        assert!(load_or_create_key(&root).is_err());
        assert_eq!(fs::read(root.join(KEY_FILE)).expect("read"), foreign);

        // A short file is not a key either.
        fs::write(root.join(KEY_FILE), b"short").expect("write");
        assert!(load_or_create_key(&root).is_err());
        assert_eq!(fs::read(root.join(KEY_FILE)).expect("read"), b"short");

        let _ = fs::remove_dir_all(&root);
    }
}
