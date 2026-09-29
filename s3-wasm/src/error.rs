use core::fmt;

/// S3 operation errors
#[derive(Debug)]
pub enum S3Error {
    /// Invalid or missing credentials
    AccessDenied(String),
    /// Bucket does not exist
    NoSuchBucket(String),
    /// Object does not exist
    NoSuchKey(String),
    /// Invalid bucket name
    InvalidBucketName(String),
    /// Invalid request parameters
    InvalidRequest(String),
    /// Invalid command
    InvalidCommand(String),
    /// Missing required argument
    MissingArgument(String),
    /// Network or HTTP error
    NetworkError(String),
    /// XML parsing error
    ParseError(String),
    /// IO error
    IoError(String),
    /// Invalid response from server
    InvalidResponse(String),
    /// Internal error
    Internal(String),
}

impl fmt::Display for S3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            S3Error::AccessDenied(msg) => write!(f, "Access denied: {}", msg),
            S3Error::NoSuchBucket(bucket) => write!(f, "Bucket not found: {}", bucket),
            S3Error::NoSuchKey(key) => write!(f, "Object not found: {}", key),
            S3Error::InvalidBucketName(name) => write!(f, "Invalid bucket name: {}", name),
            S3Error::InvalidRequest(msg) => write!(f, "Invalid request: {}", msg),
            S3Error::InvalidCommand(cmd) => write!(f, "Invalid command: {}", cmd),
            S3Error::MissingArgument(arg) => write!(f, "Missing required argument: {}", arg),
            S3Error::NetworkError(msg) => write!(f, "Network error: {}", msg),
            S3Error::ParseError(msg) => write!(f, "Parse error: {}", msg),
            S3Error::IoError(msg) => write!(f, "IO error: {}", msg),
            S3Error::InvalidResponse(msg) => write!(f, "Invalid response: {}", msg),
            S3Error::Internal(msg) => write!(f, "Internal error: {}", msg),
        }
    }
}
