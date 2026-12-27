//! 手动提交事务(DBeaver 的事务模式):查询页签在 自动提交 / 手动提交 间切换。手动模式下
//! 每个 run 的语句都在同一个钉住会话([`dbear_core::ScriptSession`])上执行——首个 run 发出
//! 方言的 `BEGIN`(Oracle 随首个语句隐式开事务,无需 BEGIN),会话随页签保存,事务保持打开,
//! 直到用户点 提交/回滚,或页签/连接关闭(自动回滚)。
//!
//! 网格编辑仍是自己的暂存-保存模型,走连接池(不进这个事务);事务控件只出现在普通查询
//! 页签上,且只在声明 [`DriverCapability::Transactions`] 的引擎可用(目前 PostgreSQL /
//! MySQL / SQLite / Oracle)。

use std::sync::Arc;

use dbear_core::{DriverCapability, DriverDialect, ScriptSession};
use gpui::{App, Context};

use super::runsql::ScriptSessionGuard;
use super::{AppView, ToastKind};
use crate::session::TxSession;

/// The `BEGIN` statement a run sends to open the tab's transaction, by dialect. Oracle starts a
/// transaction implicitly with the first statement, so there is nothing to send; SQL Server /
/// Redis / Access / ODBC never offer manual commit (no `Transactions` capability) — and a bare
/// `BEGIN` on SQL Server would not even start a transaction.
pub(super) fn begin_statement(dialect: DriverDialect) -> Option<&'static str> {
    match dialect {
        DriverDialect::Postgres | DriverDialect::Sqlite => Some("BEGIN"),
        DriverDialect::Mysql => Some("START TRANSACTION"),
        DriverDialect::Oracle => None,
        DriverDialect::SqlServer | DriverDialect::Generic => None,
    }
}

impl AppView {
    /// The active tab's manual-commit state for the query toolbar: (supported, manual, open,
    /// busy). 事务控件只属于普通查询页签——组查询、例程与视图编辑器没有单一事务会话。
    pub(super) fn tx_state(&self, index: usize) -> (bool, bool, bool, bool) {
        let Some(tab) = self.queries.get(index) else {
            return (false, false, false, false);
        };
        if tab.batch.is_some() || tab.routine.is_some() || tab.view.is_some() {
            return (false, false, false, false);
        }
        if !self.tx_supported(index) {
            return (false, false, false, false);
        }
        (
            true,
            tab.tx_manual,
            tab.tx.is_some(),
            tab.tx.as_ref().is_some_and(|tx| tx.busy),
        )
    }

    /// The transaction-mode state when no query tab is active (a data-grid or object tab): the
    /// context connection's manual default, with no transaction of its own.
    pub(super) fn tx_state_without_query(&self, cx: &App) -> (bool, bool, bool, bool) {
        let Some(connection) = self.tx_context_connection(cx) else {
            return (false, false, false, false);
        };
        let supported = self.driver_supports(connection, DriverCapability::Transactions);
        let manual = self
            .tx_manual_default
            .get(&connection)
            .copied()
            .unwrap_or(false);
        (supported, manual, false, false)
    }

    /// The connection the transaction-mode toggle acts on when no query tab is active: the
    /// active data grid's, else the object pane's.
    fn tx_context_connection(&self, cx: &App) -> Option<usize> {
        if let Some(grid) = self.active_grid.and_then(|index| self.grids.get(index)) {
            let state = &grid.read(cx).state;
            if let Some(connection) = self.connection_index_of(&state.connection) {
                return Some(connection);
            }
        }
        self.object_pane
            .as_ref()
            .map(|pane| pane.read(cx).connection_index)
    }

    /// Whether the tab's connection advertises [`DriverCapability::Transactions`].
    pub(super) fn tx_supported(&self, index: usize) -> bool {
        self.queries
            .get(index)
            .and_then(|tab| tab.connection_index)
            .is_some_and(|connection| {
                self.driver_supports(connection, DriverCapability::Transactions)
            })
    }

    /// Toggle 自动提交/手动提交 on the active query tab. With no query tab active (the user is on
    /// a grid or an object tab), the toggle flips the connection's default instead: the mode a
    /// new query tab on that connection opens in, applied to the connection's idle tabs at once.
    pub(super) fn tx_toggle_mode(&mut self, cx: &mut Context<'_, Self>) {
        let Some(index) = self.active_query else {
            let Some(connection) = self.tx_context_connection(cx) else {
                return;
            };
            if !self.driver_supports(connection, DriverCapability::Transactions) {
                self.toast(ToastKind::Info, t!("tx.unsupported").to_string(), cx);
                return;
            }
            let manual = !self
                .tx_manual_default
                .get(&connection)
                .copied()
                .unwrap_or(false);
            self.tx_manual_default.insert(connection, manual);
            for tab in &mut self.queries {
                if tab.connection_index == Some(connection) && tab.tx.is_none() {
                    tab.tx_manual = manual;
                }
            }
            cx.notify();
            return;
        };
        if !self.tx_supported(index) {
            self.toast(ToastKind::Info, t!("tx.unsupported").to_string(), cx);
            return;
        }
        let Some(tab) = self.queries.get_mut(index) else {
            return;
        };
        if tab.tx.is_some() {
            // 一个事务还在进行中:先提交或回滚,再切模式。
            self.toast(ToastKind::Info, t!("tx.mode_locked").to_string(), cx);
            return;
        }
        tab.tx_manual = !tab.tx_manual;
        // The mode is remembered per connection, so the next query tab opens in it too.
        if let Some(connection) = tab.connection_index {
            self.tx_manual_default.insert(connection, tab.tx_manual);
        }
        cx.notify();
    }

    /// Commit the active tab's open transaction.
    pub(super) fn tx_commit(&mut self, cx: &mut Context<'_, Self>) {
        self.tx_finish(false, cx);
    }

    /// Roll the active tab's open transaction back.
    pub(super) fn tx_rollback(&mut self, cx: &mut Context<'_, Self>) {
        self.tx_finish(true, cx);
    }

    fn tx_finish(&mut self, rollback: bool, cx: &mut Context<'_, Self>) {
        let Some(index) = self.active_query else {
            return;
        };
        let Some(tab) = self.queries.get_mut(index) else {
            return;
        };
        if tab.running {
            return;
        }
        let Some(tx) = tab.tx.as_mut() else {
            return;
        };
        if tx.busy {
            return;
        }
        let Some(session) = tx.guard.as_mut().and_then(|guard| guard.take()) else {
            return;
        };
        tx.busy = true;
        let tab_id = tab.id;
        let runtime = Arc::clone(&self.runtime);
        let sql = if rollback { "ROLLBACK" } else { "COMMIT" };
        cx.spawn(async move |this, cx| {
            let outcome = runtime
                .spawn(async move {
                    let mut active = session;
                    let result = active.execute(sql).await;
                    (result, active)
                })
                .await;
            let (result, session) = match outcome {
                Ok((result, session)) => (result, Some(session)),
                // The task itself died (join error): the session is gone with it.
                Err(error) => (Err(dbear_core::Error::other(error)), None),
            };
            let _ = this.update(cx, |app, cx| {
                app.tx_settled(tab_id, rollback, result.err(), session, cx)
            });
        })
        .detach();
    }

    /// The commit/rollback settled. On success the transaction is gone and the pinned session's
    /// connection returns to its pool; on failure the session goes back so the user can retry
    /// (or close the tab, which releases it).
    fn tx_settled(
        &mut self,
        tab_id: u64,
        rollback: bool,
        failure: Option<dbear_core::Error>,
        mut session: Option<Box<dyn ScriptSession>>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(failure) = failure else {
            if let Some(tab) = self.queries.iter_mut().find(|tab| tab.id == tab_id) {
                tab.tx = None;
            }
            if let Some(session) = session.take() {
                self.release_script_session(session);
            }
            let message = if rollback {
                t!("tx.rolled_back").to_string()
            } else {
                t!("tx.committed").to_string()
            };
            self.toast(ToastKind::Success, message, cx);
            cx.notify();
            return;
        };
        let mut reattached = false;
        if let Some(tab) = self.queries.iter_mut().find(|tab| tab.id == tab_id)
            && let Some(tx) = tab.tx.as_mut()
        {
            tx.busy = false;
            if let Some(guard) = tx.guard.as_mut()
                && let Some(session) = session.take()
            {
                guard.restore(session);
                reattached = true;
            }
        }
        if !reattached {
            if let Some(session) = session.take() {
                self.release_script_session(session);
            }
            if let Some(tab) = self.queries.iter_mut().find(|tab| tab.id == tab_id) {
                tab.tx = None;
            }
        }
        self.toast(
            ToastKind::Error,
            t!("tx.finish_failed", error = failure.to_string()).to_string(),
            cx,
        );
        cx.notify();
    }

    /// Take the tab's pinned transaction session out for a run, creating the tab's
    /// [`TxSession`] when this run is about to open the transaction.
    pub(super) fn tx_take_session(&mut self, index: usize) -> Option<Box<dyn ScriptSession>> {
        let tab = self.queries.get_mut(index)?;
        if !tab.tx_manual {
            return None;
        }
        if tab.tx.is_none() {
            tab.tx = Some(TxSession {
                guard: Some(ScriptSessionGuard {
                    runtime: Arc::clone(&self.runtime),
                    session: None,
                }),
                busy: false,
                execute_count: 0,
                update_count: 0,
                started: Some(std::time::Instant::now()),
            });
        }
        let tx = tab.tx.as_mut()?;
        if tx.busy {
            return None;
        }
        tx.guard.as_mut().and_then(|guard| guard.take())
    }

    /// Whether the tab's pinned transaction session is currently checked out by a run or a
    /// commit/rollback. A new manual-commit run must not start (and open a second session) until
    /// the previous one has handed the session back.
    pub(super) fn tx_session_blocked(&self, index: usize) -> bool {
        self.queries
            .get(index)
            .and_then(|tab| tab.tx.as_ref())
            .is_some_and(|tx| {
                tx.busy
                    || tx
                        .guard
                        .as_ref()
                        .is_none_or(|guard| guard.session.is_none())
            })
    }

    /// Hand a finished run's session back to the tab's transaction (the transaction stays
    /// open). The tab is resolved by its stable id; when it (or its transaction) is already gone,
    /// the connection is released instead.
    pub(super) fn tx_reattach(
        &mut self,
        tab_id: u64,
        session: Box<dyn ScriptSession>,
        executed: u32,
        succeeded: u32,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(tab) = self.queries.iter_mut().find(|tab| tab.id == tab_id)
            && let Some(tx) = tab.tx.as_mut()
        {
            let guard = tx.guard.get_or_insert_with(|| ScriptSessionGuard {
                runtime: Arc::clone(&self.runtime),
                session: None,
            });
            guard.restore(session);
            tx.execute_count = tx.execute_count.saturating_add(executed);
            tx.update_count = tx.update_count.saturating_add(succeeded);
            cx.notify();
            return;
        }
        self.release_script_session(session);
        cx.notify();
    }

    /// The transaction did not open (the connection or the `BEGIN` failed): forget the tab's
    /// transaction and release its session.
    pub(super) fn tx_detach(
        &mut self,
        tab_id: u64,
        session: Option<Box<dyn ScriptSession>>,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(tab) = self.queries.iter_mut().find(|tab| tab.id == tab_id) {
            tab.tx = None;
        }
        if let Some(session) = session {
            self.release_script_session(session);
        }
        cx.notify();
    }

    /// Release a session on the Tokio runtime — never on gpui's executor, where sqlx's pool
    /// release panics (see [`ScriptSessionGuard`]).
    pub(super) fn release_script_session(&self, session: Box<dyn ScriptSession>) {
        drop(self.runtime.spawn(async move { drop(session) }));
    }

    /// Roll a transaction back and release its guard off the UI thread (the tab or its
    /// connection closed). The pinned connection returns to its pool afterwards.
    pub(super) fn tx_release_guard(&self, guard: Option<ScriptSessionGuard>) {
        if let Some(mut guard) = guard {
            let runtime = Arc::clone(&self.runtime);
            drop(runtime.spawn(async move {
                if let Some(mut active) = guard.take() {
                    let _ = active.execute("ROLLBACK").await;
                    drop(active);
                }
            }));
        }
    }

    /// A connection is being disconnected: roll back and release every transaction its query
    /// tabs hold.
    pub(super) fn tx_release_connection(
        &mut self,
        connection_index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let mut released = false;
        let mut guards = Vec::new();
        for tab in &mut self.queries {
            if tab.connection_index != Some(connection_index) {
                continue;
            }
            if let Some(tx) = tab.tx.take() {
                guards.push(tx.guard);
                released = true;
            }
        }
        for guard in guards {
            self.tx_release_guard(guard);
        }
        if released {
            self.toast(ToastKind::Info, t!("tx.rolled_back_close").to_string(), cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_statements_follow_the_dialect() {
        assert_eq!(begin_statement(DriverDialect::Postgres), Some("BEGIN"));
        assert_eq!(
            begin_statement(DriverDialect::Mysql),
            Some("START TRANSACTION")
        );
        assert_eq!(begin_statement(DriverDialect::Sqlite), Some("BEGIN"));
        // Oracle opens a transaction implicitly; SQL Server and the gateways never get here.
        assert_eq!(begin_statement(DriverDialect::Oracle), None);
        assert_eq!(begin_statement(DriverDialect::SqlServer), None);
        assert_eq!(begin_statement(DriverDialect::Generic), None);
    }
}
