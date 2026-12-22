use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::error::{FactoryError, Result};
use crate::model::{
    AttemptRecord, AttemptStatus, FactoryEvent, TaskStatus, VerificationReport, WorkItem,
};
use crate::spec::validate_task_id;

#[derive(Clone)]
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS tasks (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                description TEXT NOT NULL,
                acceptance_criteria_json TEXT NOT NULL,
                base_branch TEXT NOT NULL,
                worker TEXT,
                depends_on_json TEXT NOT NULL,
                max_attempts INTEGER NOT NULL,
                timeout_secs INTEGER NOT NULL,
                require_approval INTEGER,
                holdout_checks_json TEXT NOT NULL,
                status TEXT NOT NULL,
                branch_name TEXT,
                worktree_path TEXT,
                current_attempt INTEGER NOT NULL DEFAULT 0,
                last_feedback TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS attempts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                attempt_num INTEGER NOT NULL,
                worker_name TEXT NOT NULL,
                status TEXT NOT NULL,
                worker_exit_code INTEGER,
                log_path TEXT,
                verification_json TEXT,
                summary TEXT,
                started_at TEXT NOT NULL,
                finished_at TEXT
            );

            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id TEXT NOT NULL,
                attempt_num INTEGER,
                event_type TEXT NOT NULL,
                message TEXT NOT NULL,
                metadata_json TEXT,
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status);
            CREATE INDEX IF NOT EXISTS idx_attempts_task ON attempts(task_id, attempt_num);
            CREATE INDEX IF NOT EXISTS idx_events_task ON events(task_id, id);
            "#,
        )?;
        Ok(())
    }

    pub fn insert_task(&self, item: &WorkItem) -> Result<()> {
        validate_task_id(&item.id)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO tasks (
                id, title, description, acceptance_criteria_json, base_branch, worker,
                depends_on_json, max_attempts, timeout_secs, require_approval,
                holdout_checks_json, status, branch_name, worktree_path, current_attempt,
                last_feedback, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
            "#,
            params![
                item.id,
                item.title,
                item.description,
                serde_json::to_string(&item.acceptance_criteria)?,
                item.base_branch,
                item.worker,
                serde_json::to_string(&item.depends_on)?,
                item.max_attempts,
                item.timeout_secs as i64,
                item.require_approval.map(|b| if b { 1i64 } else { 0i64 }),
                serde_json::to_string(&item.holdout_checks)?,
                item.status.as_str(),
                item.branch_name,
                item.worktree_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string()),
                item.current_attempt,
                item.last_feedback,
                item.created_at.to_rfc3339(),
                item.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn get_task(&self, id: &str) -> Result<WorkItem> {
        let conn = self.conn.lock().unwrap();
        let item = conn
            .query_row(
                "SELECT * FROM tasks WHERE id = ?1",
                params![id],
                row_to_task,
            )
            .optional()?
            .ok_or_else(|| FactoryError::NotFound(id.to_string()))?;
        Ok(item)
    }

    pub fn list_tasks(&self) -> Result<Vec<WorkItem>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT * FROM tasks ORDER BY created_at ASC")?;
        let rows = stmt.query_map([], row_to_task)?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row?);
        }
        Ok(tasks)
    }

    pub fn update_task_status(&self, id: &str, status: TaskStatus) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE tasks SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status.as_str(), Utc::now().to_rfc3339(), id],
        )?;
        if changed == 0 {
            return Err(FactoryError::NotFound(id.to_string()));
        }
        Ok(())
    }

    pub fn update_task_workspace(
        &self,
        id: &str,
        branch_name: Option<&str>,
        worktree_path: Option<&Path>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET branch_name = ?1, worktree_path = ?2, updated_at = ?3 WHERE id = ?4",
            params![
                branch_name,
                worktree_path.map(|p| p.to_string_lossy().to_string()),
                Utc::now().to_rfc3339(),
                id,
            ],
        )?;
        Ok(())
    }

    pub fn increment_attempt(&self, id: &str) -> Result<u32> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET current_attempt = current_attempt + 1, updated_at = ?1 WHERE id = ?2",
            params![Utc::now().to_rfc3339(), id],
        )?;
        let attempt: u32 = conn.query_row(
            "SELECT current_attempt FROM tasks WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        Ok(attempt)
    }

    pub fn set_task_feedback(&self, id: &str, feedback: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tasks SET last_feedback = ?1, updated_at = ?2 WHERE id = ?3",
            params![feedback, Utc::now().to_rfc3339(), id],
        )?;
        Ok(())
    }

    /// Returns queued tasks whose `depends_on` tasks are all `Done`.
    pub fn next_runnable_tasks(&self, limit: usize) -> Result<Vec<WorkItem>> {
        let all = self.list_tasks()?;
        let done_ids: HashSet<String> = all
            .iter()
            .filter(|t| t.status == TaskStatus::Done)
            .map(|t| t.id.clone())
            .collect();

        let runnable = all
            .into_iter()
            .filter(|t| t.status == TaskStatus::Queued)
            .filter(|t| t.depends_on.iter().all(|dep| done_ids.contains(dep)))
            .take(limit)
            .collect();
        Ok(runnable)
    }

    /// Atomically verifies `id` is `Queued`, checks all `depends_on` tasks are `Done`,
    /// and transitions `queued -> preparing` in a single guarded SQLite update.
    pub fn claim_task(&self, id: &str) -> Result<WorkItem> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut task = tx
            .query_row(
                "SELECT * FROM tasks WHERE id = ?1",
                params![id],
                row_to_task,
            )
            .optional()?
            .ok_or_else(|| FactoryError::NotFound(id.to_string()))?;

        if task.status != TaskStatus::Queued {
            return Err(FactoryError::InvalidTransition {
                task_id: task.id,
                from: task.status.to_string(),
                to: TaskStatus::Preparing.to_string(),
            });
        }

        if !task.depends_on.is_empty() {
            let mut unmet = Vec::new();
            for dep in &task.depends_on {
                let dep_status: Option<String> = tx
                    .query_row(
                        "SELECT status FROM tasks WHERE id = ?1",
                        params![dep],
                        |r| r.get(0),
                    )
                    .optional()?;
                if dep_status.as_deref() != Some(TaskStatus::Done.as_str()) {
                    unmet.push(dep.as_str());
                }
            }
            if !unmet.is_empty() {
                return Err(FactoryError::InvalidTransition {
                    task_id: task.id.clone(),
                    from: task.status.to_string(),
                    to: format!("blocked on dependencies: {}", unmet.join(", ")),
                });
            }
        }

        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let changed = tx.execute(
            "UPDATE tasks SET status = 'preparing', updated_at = ?1 WHERE id = ?2 AND status = 'queued'",
            params![now_str, task.id],
        )?;
        if changed != 1 {
            let current_status = tx
                .query_row(
                    "SELECT status FROM tasks WHERE id = ?1",
                    params![task.id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .unwrap_or_else(|| "unknown".to_string());
            return Err(FactoryError::InvalidTransition {
                task_id: task.id,
                from: current_status,
                to: TaskStatus::Preparing.to_string(),
            });
        }

        tx.commit()?;
        task.status = TaskStatus::Preparing;
        task.updated_at = now;
        Ok(task)
    }

    /// Atomically claims up to `limit` runnable queued tasks by moving them to `Preparing`.
    pub fn claim_runnable_tasks(&self, limit: usize) -> Result<Vec<WorkItem>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let all: Vec<WorkItem> = {
            let mut stmt = tx.prepare("SELECT * FROM tasks ORDER BY created_at ASC")?;
            let rows = stmt.query_map([], row_to_task)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        let done_ids: HashSet<String> = all
            .iter()
            .filter(|t| t.status == TaskStatus::Done)
            .map(|t| t.id.clone())
            .collect();

        let mut claimed = Vec::new();
        let now = Utc::now();
        let now_str = now.to_rfc3339();

        for mut task in all {
            if claimed.len() >= limit {
                break;
            }
            if task.status != TaskStatus::Queued {
                continue;
            }
            if !task.depends_on.iter().all(|dep| done_ids.contains(dep)) {
                continue;
            }
            let changed = tx.execute(
                "UPDATE tasks SET status = 'preparing', updated_at = ?1 WHERE id = ?2 AND status = 'queued'",
                params![now_str, task.id],
            )?;
            if changed == 1 {
                task.status = TaskStatus::Preparing;
                task.updated_at = now;
                claimed.push(task);
            }
        }
        tx.commit()?;
        Ok(claimed)
    }

    /// Ensures the task has at least one remaining attempt (used when a human rejects or retries).
    pub fn ensure_remaining_attempt(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            UPDATE tasks
            SET max_attempts = CASE
                WHEN current_attempt >= max_attempts THEN current_attempt + 1
                ELSE max_attempts
            END,
            updated_at = ?1
            WHERE id = ?2
            "#,
            params![Utc::now().to_rfc3339(), id],
        )?;
        Ok(())
    }

    /// Re-queues tasks left in transient in-flight states after an unexpected shutdown.
    pub fn recover_interrupted_tasks(&self) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let count = conn.execute(
            r#"
            UPDATE tasks
            SET status = 'queued', updated_at = ?1
            WHERE status IN ('preparing', 'running', 'verifying', 'integrating')
            "#,
            params![Utc::now().to_rfc3339()],
        )?;
        Ok(count)
    }

    pub fn start_attempt(
        &self,
        task_id: &str,
        attempt_num: u32,
        worker_name: &str,
        log_path: Option<&Path>,
    ) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO attempts (
                task_id, attempt_num, worker_name, status, log_path, started_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            "#,
            params![
                task_id,
                attempt_num,
                worker_name,
                AttemptStatus::Running.as_str(),
                log_path.map(|p| p.to_string_lossy().to_string()),
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn finish_attempt(
        &self,
        attempt_id: i64,
        status: AttemptStatus,
        worker_exit_code: Option<i32>,
        verification: Option<&VerificationReport>,
        summary: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let ver_json = verification.map(serde_json::to_string).transpose()?;
        conn.execute(
            r#"
            UPDATE attempts
            SET status = ?1, worker_exit_code = ?2, verification_json = ?3,
                summary = ?4, finished_at = ?5
            WHERE id = ?6
            "#,
            params![
                status.as_str(),
                worker_exit_code,
                ver_json,
                summary,
                Utc::now().to_rfc3339(),
                attempt_id,
            ],
        )?;
        Ok(())
    }

    pub fn list_attempts(&self, task_id: &str) -> Result<Vec<AttemptRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT * FROM attempts WHERE task_id = ?1 ORDER BY attempt_num ASC")?;
        let rows = stmt.query_map(params![task_id], row_to_attempt)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn record_event(
        &self,
        task_id: &str,
        attempt_num: Option<u32>,
        event_type: &str,
        message: &str,
        metadata: Option<serde_json::Value>,
    ) -> Result<FactoryEvent> {
        let created_at = Utc::now();
        let meta_json = metadata.as_ref().map(|m| m.to_string());
        let id = {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                r#"
                INSERT INTO events (task_id, attempt_num, event_type, message, metadata_json, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                "#,
                params![
                    task_id,
                    attempt_num,
                    event_type,
                    message,
                    meta_json,
                    created_at.to_rfc3339(),
                ],
            )?;
            conn.last_insert_rowid()
        };
        Ok(FactoryEvent {
            id,
            task_id: task_id.to_string(),
            attempt_num,
            event_type: event_type.to_string(),
            message: message.to_string(),
            metadata,
            created_at,
        })
    }

    pub fn list_events(&self, task_id: &str) -> Result<Vec<FactoryEvent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT * FROM events WHERE task_id = ?1 ORDER BY id ASC")?;
        let rows = stmt.query_map(params![task_id], row_to_event)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }
}

fn parse_dt(s: String) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })
}

fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkItem> {
    let criteria_raw: String = row.get("acceptance_criteria_json")?;
    let deps_raw: String = row.get("depends_on_json")?;
    let holdouts_raw: String = row.get("holdout_checks_json")?;
    let status_raw: String = row.get("status")?;
    let req_approval: Option<i64> = row.get("require_approval")?;
    let worktree_raw: Option<String> = row.get("worktree_path")?;

    Ok(WorkItem {
        id: row.get("id")?,
        title: row.get("title")?,
        description: row.get("description")?,
        acceptance_criteria: serde_json::from_str(&criteria_raw).unwrap_or_default(),
        base_branch: row.get("base_branch")?,
        worker: row.get("worker")?,
        depends_on: serde_json::from_str(&deps_raw).unwrap_or_default(),
        max_attempts: row.get("max_attempts")?,
        timeout_secs: row.get::<_, i64>("timeout_secs")? as u64,
        require_approval: req_approval.map(|v| v != 0),
        holdout_checks: serde_json::from_str(&holdouts_raw).unwrap_or_default(),
        status: status_raw.parse().unwrap_or(TaskStatus::Failed),
        branch_name: row.get("branch_name")?,
        worktree_path: worktree_raw.map(PathBuf::from),
        current_attempt: row.get("current_attempt")?,
        last_feedback: row.get("last_feedback")?,
        created_at: parse_dt(row.get("created_at")?)?,
        updated_at: parse_dt(row.get("updated_at")?)?,
    })
}

fn row_to_attempt(row: &rusqlite::Row<'_>) -> rusqlite::Result<AttemptRecord> {
    let status_raw: String = row.get("status")?;
    let log_raw: Option<String> = row.get("log_path")?;
    let ver_raw: Option<String> = row.get("verification_json")?;
    let finished_raw: Option<String> = row.get("finished_at")?;

    Ok(AttemptRecord {
        id: row.get("id")?,
        task_id: row.get("task_id")?,
        attempt_num: row.get("attempt_num")?,
        worker_name: row.get("worker_name")?,
        status: status_raw.parse().unwrap_or(AttemptStatus::Failed),
        worker_exit_code: row.get("worker_exit_code")?,
        log_path: log_raw.map(PathBuf::from),
        verification: ver_raw.and_then(|s| serde_json::from_str(&s).ok()),
        summary: row.get("summary")?,
        started_at: parse_dt(row.get("started_at")?)?,
        finished_at: finished_raw.map(parse_dt).transpose()?,
    })
}

fn row_to_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<FactoryEvent> {
    let meta_raw: Option<String> = row.get("metadata_json")?;
    Ok(FactoryEvent {
        id: row.get("id")?,
        task_id: row.get("task_id")?,
        attempt_num: row.get("attempt_num")?,
        event_type: row.get("event_type")?,
        message: row.get("message")?,
        metadata: meta_raw.and_then(|s| serde_json::from_str(&s).ok()),
        created_at: parse_dt(row.get("created_at")?)?,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;

    fn make_item(id: &str, depends_on: Vec<&str>) -> WorkItem {
        let now = Utc::now();
        WorkItem {
            id: id.to_string(),
            title: format!("Task {id}"),
            description: String::new(),
            acceptance_criteria: vec![],
            base_branch: "main".to_string(),
            worker: None,
            depends_on: depends_on.into_iter().map(String::from).collect(),
            max_attempts: 2,
            timeout_secs: 60,
            require_approval: Some(false),
            holdout_checks: vec![],
            status: TaskStatus::Queued,
            branch_name: None,
            worktree_path: None,
            current_attempt: 0,
            last_feedback: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn claim_task_enforces_status_and_dependencies() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("factory.db");
        let store = SqliteStore::open(&db_path).unwrap();

        // Missing task -> NotFound
        let err = store.claim_task("missing").unwrap_err();
        assert!(matches!(err, FactoryError::NotFound(_)));

        store.insert_task(&make_item("step-a", vec![])).unwrap();
        store
            .insert_task(&make_item("step-b", vec!["step-a"]))
            .unwrap();

        // Unmet dependency -> InvalidTransition
        let err = store.claim_task("step-b").unwrap_err();
        assert!(
            matches!(err, FactoryError::InvalidTransition { ref to, .. } if to.contains("step-a")),
            "expected blocked InvalidTransition, got {err:?}"
        );
        assert_eq!(store.get_task("step-b").unwrap().status, TaskStatus::Queued);

        // Claim step-a transitions queued -> preparing
        let claimed = store.claim_task("step-a").unwrap();
        assert_eq!(claimed.status, TaskStatus::Preparing);
        assert_eq!(
            store.get_task("step-a").unwrap().status,
            TaskStatus::Preparing
        );

        // Second claim on already-preparing task fails with InvalidTransition
        let err = store.claim_task("step-a").unwrap_err();
        assert!(matches!(err, FactoryError::InvalidTransition { .. }));

        // Once step-a is Done, step-b can be claimed
        store
            .update_task_status("step-a", TaskStatus::Done)
            .unwrap();
        let claimed_b = store.claim_task("step-b").unwrap();
        assert_eq!(claimed_b.status, TaskStatus::Preparing);
    }

    #[test]
    fn concurrent_claim_task_allows_only_one_winner() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("factory.db");
        let store = SqliteStore::open(&db_path).unwrap();
        store.insert_task(&make_item("contested", vec![])).unwrap();

        let workers = 6;
        let barrier = Arc::new(Barrier::new(workers));
        let mut handles = Vec::new();

        for _ in 0..workers {
            let db_path = db_path.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                // Separate SqliteStore connections simulate separate OS processes.
                let conn_store = SqliteStore::open(&db_path).unwrap();
                barrier.wait();
                conn_store.claim_task("contested")
            }));
        }

        let mut winners = 0;
        let mut invalid_transitions = 0;
        for handle in handles {
            match handle.join().unwrap() {
                Ok(task) => {
                    assert_eq!(task.status, TaskStatus::Preparing);
                    winners += 1;
                }
                Err(FactoryError::InvalidTransition { .. }) => {
                    invalid_transitions += 1;
                }
                Err(other) => panic!("unexpected claim_task error: {other:?}"),
            }
        }

        assert_eq!(winners, 1, "exactly one contender must claim the task");
        assert_eq!(invalid_transitions, workers - 1);
    }
}
