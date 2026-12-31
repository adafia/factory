pub mod clean;
pub mod config;
pub mod context;
pub mod detect;
pub mod doctor;
pub mod engine;
pub mod error;
pub mod git;
pub mod intake;
pub mod integrator;
pub mod model;
pub mod paths;
pub mod process;
pub mod sandbox;
pub mod spec;
pub mod store;
pub mod update;
pub mod verifier;
pub mod worker;

pub use clean::{
    CleanOptions, CleanReport, GlobalCleanOptions, GlobalCleanReport, RepoDiskUsage, clean_global,
    clean_global_in, prune_expired_artifacts,
};
pub use config::{
    CheckSpec, FactoryConfig, HoldoutOverlay, IntegrationMode, WorkerKind, WorkerProfile,
};
pub use context::ContextAssembler;
pub use detect::{DetectedStack, DetectedWorker, detect_installed_workers, detect_project_stacks};
pub use doctor::{DoctorCheck, DoctorReport, DoctorStatus, run_doctor};
pub use engine::{
    EventListener, FactoryEngine, InitOptions, InitSummary, WatchLock, validate_dependency_graph,
};
pub use error::{FactoryError, Result};
pub use intake::{
    ClarifyingQuestion, CommittedIntake, GeneratedHoldoutCheck, GeneratedHoldoutFile, IntakePlan,
    IntakeTaskDraft, QaAnswer, TriageResult, analyze_story, collect_repo_snapshot,
    commit_intake_plan, extract_json_block, extract_json_with_diagnostics,
    repair_invalid_json_escapes, synthesize_plan,
};
pub use integrator::{GitIntegrator, IntegrationOutcome, Integrator};
pub use model::{
    AttemptRecord, AttemptStatus, CheckResult, CheckTier, FactoryEvent, TaskStatus,
    VerificationReport, WorkItem,
};
pub use paths::{
    RepoMetadata, RepoPaths, StorageMode, global_cache_dir, global_data_dir, repo_key_for,
    repo_paths_for_mode, resolve_repo_paths,
};
pub use sandbox::{GitWorktreeSandbox, Sandbox, SandboxHandle, discover_repo_root};
pub use spec::{WorkSpec, validate_task_id};
pub use store::SqliteStore;
pub use update::{UpdateOptions, UpdateReport, UpdateStatus, cleanup_stale_old_binary, run_update};
pub use verifier::{ShellVerifier, Verifier};
pub use worker::{CliWorker, Worker, WorkerOutcome, WorkerRequest};
