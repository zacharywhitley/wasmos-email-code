//! D3 (honest-limits): AWS ECS Fargate RunTask shapes.
//!
//! The ECS API uses `application/x-amz-json-1.1` with
//! `X-Amz-Target: AmazonEC2ContainerServiceV20141113.<Action>`.
//! Request bodies are JSON; the fields modeled below cover what
//! we need for one-shot Fargate tasks running the build-agent.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Request body for `AmazonEC2ContainerServiceV20141113.RunTask`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTaskRequest {
    pub cluster: String,
    pub task_definition: String,
    pub launch_type: String,
    pub network_configuration: NetworkConfiguration,
    pub overrides: TaskOverrides,
    pub count: u32,
    pub propagate_tags: String,
    pub tags: Vec<Tag>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkConfiguration {
    pub awsvpc_configuration: AwsVpcConfiguration,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsVpcConfiguration {
    pub subnets: Vec<String>,
    pub security_groups: Vec<String>,
    pub assign_public_ip: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskOverrides {
    pub container_overrides: Vec<ContainerOverride>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerOverride {
    pub name: String,
    pub environment: Vec<KeyValuePair>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyValuePair {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tag {
    pub key: String,
    pub value: String,
}

/// Response shape for RunTask and DescribeTasks.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TasksResponse {
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub failures: Vec<Failure>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub task_arn: String,
    #[serde(default)]
    pub last_status: Option<String>,
    #[serde(default)]
    pub desired_status: Option<String>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub details: Vec<KeyValuePair>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Failure {
    #[serde(default)]
    pub arn: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Build the RunTask body. The lease token lands on the container
/// override's `environment` as `WASMOS_LEASE_TOKEN`; the ECS task
/// definition sets the container name the override targets
/// (defaults to `wasmos-build-agent`).
pub fn build_run_task_body(
    cluster: &str,
    task_definition: &str,
    container_name: &str,
    subnets: Vec<String>,
    security_groups: Vec<String>,
    capability_token_hex: &str,
) -> RunTaskRequest {
    RunTaskRequest {
        cluster: cluster.into(),
        task_definition: task_definition.into(),
        launch_type: "FARGATE".into(),
        network_configuration: NetworkConfiguration {
            awsvpc_configuration: AwsVpcConfiguration {
                subnets,
                security_groups,
                assign_public_ip: "ENABLED".into(),
            },
        },
        overrides: TaskOverrides {
            container_overrides: vec![ContainerOverride {
                name: container_name.into(),
                environment: vec![KeyValuePair {
                    name: "WASMOS_LEASE_TOKEN".into(),
                    value: capability_token_hex.into(),
                }],
            }],
        },
        count: 1,
        propagate_tags: "TASK_DEFINITION".into(),
        tags: vec![Tag {
            key: "wasmos-managed".into(),
            value: "true".into(),
        }],
    }
}

/// `StopTask` request. Includes a reason so the operator sees
/// why in the ECS console.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopTaskRequest {
    pub cluster: String,
    pub task: String,
    pub reason: String,
}

/// `DescribeTasks` request.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DescribeTasksRequest {
    pub cluster: String,
    pub tasks: Vec<String>,
}

/// Find the task's public v4 IP in its attachments (set when
/// `assignPublicIp = ENABLED`). Returns None before the ENI is
/// attached.
pub fn public_ip(task: &Task) -> Option<&str> {
    task.attachments
        .iter()
        .filter(|a| a.kind.as_deref() == Some("ElasticNetworkInterface"))
        .flat_map(|a| a.details.iter())
        .find(|kv| kv.name == "privateIPv4Address")
        .map(|kv| kv.value.as_str())
}

/// X-Amz-Target header value for an ECS action.
pub fn target_for(action: &str) -> String {
    format!("AmazonEC2ContainerServiceV20141113.{action}")
}

/// What the signer needs to prepare an authenticated request. The
/// provider owns the body + headers; a Signer implementation
/// computes the AWS4-HMAC-SHA256 Authorization header + any
/// additional sigv4 headers (X-Amz-Date, X-Amz-Content-Sha256).
pub struct UnsignedRequest<'a> {
    pub method: &'a str,
    pub region: &'a str,
    pub service: &'a str, // "ecs"
    pub host: &'a str,
    pub target: &'a str,
    pub body_json: &'a [u8],
}

/// What the signer produces: headers to splice into the request.
#[derive(Debug, Clone, Default)]
pub struct SignedHeaders(pub HashMap<String, String>);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_task_body_carries_lease_token_and_fargate() {
        let req = build_run_task_body(
            "wasmos-cluster",
            "wasmos-build-agent-td:7",
            "wasmos-build-agent",
            vec!["subnet-aaa".into()],
            vec!["sg-bbb".into()],
            "abcdef0123",
        );
        let body = serde_json::to_value(&req).unwrap();
        assert_eq!(body["cluster"], "wasmos-cluster");
        assert_eq!(body["taskDefinition"], "wasmos-build-agent-td:7");
        assert_eq!(body["launchType"], "FARGATE");
        assert_eq!(body["count"], 1);
        let net = &body["networkConfiguration"]["awsvpcConfiguration"];
        assert_eq!(net["subnets"][0], "subnet-aaa");
        assert_eq!(net["securityGroups"][0], "sg-bbb");
        assert_eq!(net["assignPublicIp"], "ENABLED");
        let overrides = body["overrides"]["containerOverrides"][0].clone();
        assert_eq!(overrides["name"], "wasmos-build-agent");
        let env = &overrides["environment"][0];
        assert_eq!(env["name"], "WASMOS_LEASE_TOKEN");
        assert_eq!(env["value"], "abcdef0123");
        assert_eq!(body["tags"][0]["key"], "wasmos-managed");
    }

    #[test]
    fn describe_tasks_response_deserializes_running() {
        let json = r#"{
            "tasks": [{
                "taskArn": "arn:aws:ecs:us-east-1:1234:task/wasmos-cluster/abc",
                "lastStatus": "RUNNING",
                "desiredStatus": "RUNNING",
                "attachments": [{
                    "type": "ElasticNetworkInterface",
                    "details": [
                        {"name": "privateIPv4Address", "value": "10.0.1.5"},
                        {"name": "subnetId", "value": "subnet-aaa"}
                    ]
                }]
            }],
            "failures": []
        }"#;
        let r: TasksResponse = serde_json::from_str(json).unwrap();
        let task = &r.tasks[0];
        assert_eq!(task.last_status.as_deref(), Some("RUNNING"));
        assert_eq!(public_ip(task), Some("10.0.1.5"));
    }

    #[test]
    fn describe_tasks_response_minimal() {
        let json = r#"{"tasks":[{"taskArn":"arn:task/x"}]}"#;
        let r: TasksResponse = serde_json::from_str(json).unwrap();
        assert!(r.tasks[0].last_status.is_none());
        assert!(public_ip(&r.tasks[0]).is_none());
    }

    #[test]
    fn describe_tasks_response_with_failures() {
        let json = r#"{"tasks":[],"failures":[{"arn":"arn:task/x","reason":"MISSING"}]}"#;
        let r: TasksResponse = serde_json::from_str(json).unwrap();
        assert!(r.tasks.is_empty());
        assert_eq!(r.failures[0].reason.as_deref(), Some("MISSING"));
    }

    #[test]
    fn target_for_action() {
        assert_eq!(
            target_for("RunTask"),
            "AmazonEC2ContainerServiceV20141113.RunTask"
        );
    }

    #[test]
    fn stop_task_body_shape() {
        let req = StopTaskRequest {
            cluster: "c".into(),
            task: "arn:task/x".into(),
            reason: "wasmos lease released".into(),
        };
        let body = serde_json::to_value(&req).unwrap();
        assert_eq!(body["cluster"], "c");
        assert_eq!(body["task"], "arn:task/x");
        assert_eq!(body["reason"], "wasmos lease released");
    }
}
