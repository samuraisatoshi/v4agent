pub mod acp;
pub mod connect;
pub mod control;
pub mod error;
pub mod grpc;
pub mod mcp;

pub use acp::{AcpRequest, AcpResponse, AcpRouter};
pub use connect::ConnectServer;
pub use control::{
    compute_ticket_digest, current_unix_ms, load_footer, validate_ticket, ControlLimits,
    ControlPlane, HeaderSearchReport, InspectReport, OntologicalDiffReport,
};
pub use error::{AgentError, AgentErrorCode};
pub use grpc::{
    DataPlaneService, V4AgentDataPlane, V4AgentDataPlaneClient, V4AgentDataPlaneServer,
};
pub use mcp::McpServer;
