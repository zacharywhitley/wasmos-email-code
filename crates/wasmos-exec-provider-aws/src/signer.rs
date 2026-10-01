//! D3 (honest-limits): AWS sigv4 signer trait.
//!
//! Rolling our own sigv4 would duplicate code that `aws-sigv4` /
//! `aws-smithy-runtime` already ship. Rather than take that dep,
//! this crate defines a tiny `Signer` trait operators implement:
//! handed an unsigned request shape, return the headers to attach.
//!
//! Reference impls:
//!
//! - `UnconfiguredSigner`: default. acquire() refuses with a
//!   clear "no AWS signer configured" diagnostic.
//! - operator-provided: wraps `aws-sigv4` crate or similar.
//!
//! This way the provider compiles everywhere, unit tests work on
//! macOS, and the sigv4 dep stays out of our dep graph until an
//! operator opts in.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use thiserror::Error;

use crate::ecs::{SignedHeaders, UnsignedRequest};

#[async_trait]
pub trait Signer: Send + Sync {
    async fn sign<'a>(
        &self,
        req: UnsignedRequest<'a>,
    ) -> Result<SignedHeaders, SignerError>;
}

#[derive(Debug, Error)]
pub enum SignerError {
    #[error("sigv4 signer: {0}")]
    Other(String),
    #[error("sigv4 signer: credentials unavailable: {0}")]
    Credentials(String),
    #[error("sigv4 signer: not configured")]
    Unconfigured,
}

/// Shared signer handle. The provider holds this; a user calls
/// `AwsProvider::with_signer` to replace the default.
pub type SignerHandle = Arc<dyn Signer>;

/// Default. Rejects everything so the provider can refuse
/// cleanly without pretending to sign.
pub struct UnconfiguredSigner;

#[async_trait]
impl Signer for UnconfiguredSigner {
    async fn sign<'a>(
        &self,
        _req: UnsignedRequest<'a>,
    ) -> Result<SignedHeaders, SignerError> {
        Err(SignerError::Unconfigured)
    }
}

/// A trivial signer useful for tests: returns a fixed set of
/// headers so tests can prove the provider plumbs them through.
pub struct StaticSigner {
    pub headers: HashMap<String, String>,
}

#[async_trait]
impl Signer for StaticSigner {
    async fn sign<'a>(
        &self,
        _req: UnsignedRequest<'a>,
    ) -> Result<SignedHeaders, SignerError> {
        Ok(SignedHeaders(self.headers.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unconfigured_rejects() {
        let s = UnconfiguredSigner;
        let req = UnsignedRequest {
            method: "POST",
            region: "us-east-1",
            service: "ecs",
            host: "ecs.us-east-1.amazonaws.com",
            target: "AmazonEC2ContainerServiceV20141113.RunTask",
            body_json: b"{}",
        };
        let err = s.sign(req).await.unwrap_err();
        assert!(matches!(err, SignerError::Unconfigured));
    }

    #[tokio::test]
    async fn static_signer_returns_fixed_headers() {
        let mut h = HashMap::new();
        h.insert("Authorization".to_string(), "AWS4-HMAC-SHA256 ...".to_string());
        let s = StaticSigner { headers: h };
        let req = UnsignedRequest {
            method: "POST",
            region: "us-east-1",
            service: "ecs",
            host: "ecs.us-east-1.amazonaws.com",
            target: "AmazonEC2ContainerServiceV20141113.RunTask",
            body_json: b"{}",
        };
        let signed = s.sign(req).await.unwrap();
        assert_eq!(
            signed.0.get("Authorization").map(String::as_str),
            Some("AWS4-HMAC-SHA256 ..."),
        );
    }
}
