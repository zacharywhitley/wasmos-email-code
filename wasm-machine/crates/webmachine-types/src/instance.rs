//! Machine instance state and records.

/// Instance lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstanceState {
    Admitted,
    Materializing,
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed,
    Denied,
    Queued,
}

/// Runtime record of a managed instance.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InstanceRecord {
    pub instance_id: String,
    pub machine_id: String,
    pub state: InstanceState,
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Summary info returned by list/status queries.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InstanceInfo {
    pub instance_id: String,
    pub machine_id: String,
    pub state: InstanceState,
    pub name: String,
    pub uptime_secs: Option<u64>,
}
