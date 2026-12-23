pub mod acp;
pub mod connect;
pub mod control;
pub mod doctor;
pub mod error;
pub mod grpc;
pub mod mcp;
pub mod setup;
pub mod tui;

pub use acp::{AcpRequest, AcpResponse, AcpRouter};
pub use connect::ConnectServer;
pub use control::{
    compute_ticket_digest, current_unix_ms, load_footer, validate_ticket, ControlLimits,
    ControlPlane, HeaderSearchReport, InspectReport, OntologicalDiffReport,
};
pub use doctor::{format_doctor_text, run_doctor, DoctorCheck, DoctorOptions, DoctorReport};
pub use error::{AgentError, AgentErrorCode};
pub use grpc::{
    DataPlaneService, V4AgentDataPlane, V4AgentDataPlaneClient, V4AgentDataPlaneServer,
};
pub use mcp::McpServer;
pub use setup::{
    count_v4z_archives, discover_workbenches, plan_and_apply_setup, resolve_home_dir,
    DiscoveredWorkbench, HardwareProfile, PlannedChange, SetupOptions, SetupReport, WorkbenchKind,
};
pub use tui::run_setup_tui;
