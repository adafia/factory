pub mod clean;
pub mod config;
pub mod context;
pub mod doctor;
pub mod engine;
pub mod error;
pub mod git;
pub mod integrator;
pub mod model;
pub mod process;
pub mod sandbox;
pub mod spec;
pub mod store;
pub mod update;
pub mod verifier;
pub mod worker;

pub use clean::{CleanOptions, CleanReport};
pub use config::{CheckSpec, FactoryConfig, IntegrationMode, WorkerKind, WorkerProfile};
pub use context::ContextAssembler;
pub use doctor::{DoctorCheck, DoctorReport, DoctorStatus, run_doctor};
pub use engine::{EventListener, FactoryEngine, WatchLock, validate_dependency_graph};
pub use error::{FactoryError, Result};
pub use integrator::{GitIntegrator, IntegrationOutcome, Integrator};
pub use model::{
    AttemptRecord, AttemptStatus, CheckResult, CheckTier, FactoryEvent, TaskStatus,
    VerificationReport, WorkItem,
};
pub use sandbox::{GitWorktreeSandbox, Sandbox, SandboxHandle, discover_repo_root};
pub use spec::{WorkSpec, validate_task_id};
pub use store::SqliteStore;
pub use update::{UpdateOptions, UpdateReport, UpdateStatus, cleanup_stale_old_binary, run_update};
pub use verifier::{ShellVerifier, Verifier};
pub use worker::{CliWorker, Worker, WorkerOutcome, WorkerRequest};
