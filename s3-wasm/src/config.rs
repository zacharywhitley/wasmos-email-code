use crate::bindings::wasi::cli::environment;
use crate::error::S3Error;

/// S3 operation mode
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// AWS S3 with region-specific endpoints
    Aws,
    /// Standard S3-compatible API (MinIO, R2, etc.)
    Standard,
}

impl Default for Mode {
    fn default() -> Self {
        Mode::Aws
    }
}

/// Configuration for S3 operations
#[derive(Debug, Clone)]
pub struct Config {
    /// Operation mode (aws or standard)
    pub mode: Mode,
    /// AWS region (for AWS mode)
    pub region: String,
    /// Custom endpoint URL (for standard mode)
    pub endpoint: Option<String>,
    /// Access key ID
    pub access_key: String,
    /// Secret access key
    pub secret_key: String,
    /// Session token (for temporary credentials)
    pub session_token: Option<String>,
    /// Use path-style URLs
    pub path_style: bool,
    /// Command to execute
    pub command: String,
    /// Bucket name
    pub bucket: Option<String>,
    /// Object key
    pub key: Option<String>,
    /// Output file path (for get)
    pub output: Option<String>,
    /// Input file path (for put)
    pub file: Option<String>,
    /// Content type (for put)
    pub content_type: Option<String>,
    /// Prefix for list operations
    pub prefix: Option<String>,
    /// Max keys for list operations
    pub max_keys: Option<u32>,
    /// Copy source for copy operations (format: /source-bucket/source-key)
    pub copy_source: Option<String>,
    /// Upload ID for multipart operations
    pub upload_id: Option<String>,
    /// Part number for multipart upload part
    pub part_number: Option<u32>,
    /// Comma-separated list of parts for complete-multipart (format: 1:etag1,2:etag2)
    pub parts: Option<String>,
    /// Part size in bytes for multipart upload (default: 5MB)
    pub part_size: Option<usize>,
}

impl Config {
    /// Parse configuration from CLI arguments
    pub fn from_args(args: &[String]) -> Result<Self, S3Error> {
        let mut config = Config {
            mode: Mode::Aws,
            region: "us-east-1".to_string(),
            endpoint: None,
            access_key: String::new(),
            secret_key: String::new(),
            session_token: None,
            path_style: false,
            command: String::new(),
            bucket: None,
            key: None,
            output: None,
            file: None,
            content_type: None,
            prefix: None,
            max_keys: None,
            copy_source: None,
            upload_id: None,
            part_number: None,
            parts: None,
            part_size: None,
        };

        // Get credentials from environment first
        for (key, value) in environment::get_environment() {
            match key.as_str() {
                "AWS_ACCESS_KEY_ID" | "S3_ACCESS_KEY" => config.access_key = value,
                "AWS_SECRET_ACCESS_KEY" | "S3_SECRET_KEY" => config.secret_key = value,
                "AWS_SESSION_TOKEN" => config.session_token = Some(value),
                "AWS_REGION" | "AWS_DEFAULT_REGION" => config.region = value,
                "S3_ENDPOINT" => config.endpoint = Some(value),
                _ => {}
            }
        }

        // Parse command line arguments
        let mut i = 1; // Skip program name
        let mut positional = Vec::new();

        while i < args.len() {
            let arg = &args[i];

            if arg.starts_with("--") {
                let (key, value) = if let Some(eq_pos) = arg.find('=') {
                    (arg[2..eq_pos].to_string(), Some(arg[eq_pos + 1..].to_string()))
                } else if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    (arg[2..].to_string(), Some(args[i].clone()))
                } else {
                    (arg[2..].to_string(), None)
                };

                match key.as_str() {
                    "mode" => {
                        if let Some(v) = value {
                            config.mode = match v.as_str() {
                                "aws" => Mode::Aws,
                                "standard" => Mode::Standard,
                                _ => return Err(S3Error::InvalidRequest(
                                    format!("Invalid mode '{}'. Use 'aws' or 'standard'", v)
                                )),
                            };
                        }
                    }
                    "region" => {
                        if let Some(v) = value {
                            config.region = v;
                        }
                    }
                    "endpoint" => {
                        if let Some(v) = value {
                            config.endpoint = Some(v);
                        }
                    }
                    "access-key" => {
                        if let Some(v) = value {
                            config.access_key = v;
                        }
                    }
                    "secret-key" => {
                        if let Some(v) = value {
                            config.secret_key = v;
                        }
                    }
                    "path-style" => {
                        config.path_style = true;
                    }
                    "output" => {
                        if let Some(v) = value {
                            config.output = Some(v);
                        }
                    }
                    "file" => {
                        if let Some(v) = value {
                            config.file = Some(v);
                        }
                    }
                    "content-type" => {
                        if let Some(v) = value {
                            config.content_type = Some(v);
                        }
                    }
                    "prefix" => {
                        if let Some(v) = value {
                            config.prefix = Some(v);
                        }
                    }
                    "max-keys" => {
                        if let Some(v) = value {
                            config.max_keys = v.parse().ok();
                        }
                    }
                    "copy-source" => {
                        if let Some(v) = value {
                            config.copy_source = Some(v);
                        }
                    }
                    "upload-id" => {
                        if let Some(v) = value {
                            config.upload_id = Some(v);
                        }
                    }
                    "part-number" => {
                        if let Some(v) = value {
                            config.part_number = v.parse().ok();
                        }
                    }
                    "parts" => {
                        if let Some(v) = value {
                            config.parts = Some(v);
                        }
                    }
                    "part-size" => {
                        if let Some(v) = value {
                            // Parse as MB and convert to bytes
                            if let Some(mb) = v.parse::<usize>().ok() {
                                config.part_size = Some(mb * 1024 * 1024);
                            }
                        }
                    }
                    "help" => {
                        config.command = "help".to_string();
                        return Ok(config);
                    }
                    _ => {}
                }
            } else if arg.starts_with('-') && arg.len() == 2 {
                match arg.chars().nth(1) {
                    Some('h') => {
                        config.command = "help".to_string();
                        return Ok(config);
                    }
                    Some('o') if i + 1 < args.len() => {
                        i += 1;
                        config.output = Some(args[i].clone());
                    }
                    Some('f') if i + 1 < args.len() => {
                        i += 1;
                        config.file = Some(args[i].clone());
                    }
                    _ => {}
                }
            } else {
                positional.push(arg.clone());
            }

            i += 1;
        }

        // Parse positional arguments: command, bucket, key
        if positional.is_empty() {
            config.command = "help".to_string();
        } else {
            config.command = positional[0].clone();
            if positional.len() > 1 {
                config.bucket = Some(positional[1].clone());
            }
            if positional.len() > 2 {
                config.key = Some(positional[2].clone());
            }
        }

        // Validate required fields
        if config.command != "help" {
            if config.access_key.is_empty() {
                return Err(S3Error::MissingArgument(
                    "access-key (or AWS_ACCESS_KEY_ID environment variable)".to_string()
                ));
            }
            if config.secret_key.is_empty() {
                return Err(S3Error::MissingArgument(
                    "secret-key (or AWS_SECRET_ACCESS_KEY environment variable)".to_string()
                ));
            }
            if config.mode == Mode::Standard && config.endpoint.is_none() {
                return Err(S3Error::MissingArgument(
                    "endpoint is required for standard mode".to_string()
                ));
            }
        }

        Ok(config)
    }

    /// Get the S3 endpoint URL
    pub fn get_endpoint(&self) -> String {
        match self.mode {
            Mode::Standard => self.endpoint.clone().unwrap_or_default(),
            Mode::Aws => format!("https://s3.{}.amazonaws.com", self.region),
        }
    }

    /// Get the bucket-specific endpoint URL
    pub fn get_bucket_endpoint(&self, bucket: &str) -> String {
        let base = self.get_endpoint();

        if self.path_style || self.mode == Mode::Standard {
            // Path-style: https://endpoint/bucket
            format!("{}/{}", base, bucket)
        } else {
            // Virtual-hosted style: https://bucket.s3.region.amazonaws.com
            let base = base.replace("https://s3.", &format!("https://{}.s3.", bucket));
            base
        }
    }
}
