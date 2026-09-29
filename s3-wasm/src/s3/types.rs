/// Object metadata from S3
#[derive(Debug, Clone, Default)]
pub struct ObjectMetadata {
    pub content_type: Option<String>,
    pub content_length: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// Object info from list operations
#[derive(Debug, Clone)]
pub struct ObjectInfo {
    pub key: String,
    pub size: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub storage_class: Option<String>,
}

/// Result of list objects operation
#[derive(Debug, Clone, Default)]
pub struct ListObjectsOutput {
    pub objects: Vec<ObjectInfo>,
    pub common_prefixes: Vec<String>,
    pub next_continuation_token: Option<String>,
    pub is_truncated: bool,
}

/// Result of get object operation
#[derive(Debug, Clone)]
pub struct GetObjectOutput {
    pub body: Vec<u8>,
    pub metadata: ObjectMetadata,
}

/// Result of put object operation
#[derive(Debug, Clone)]
pub struct PutObjectOutput {
    pub etag: String,
}

/// Result of head object operation
#[derive(Debug, Clone)]
pub struct HeadObjectOutput {
    pub metadata: ObjectMetadata,
}

/// Bucket information from list buckets operation
#[derive(Debug, Clone)]
pub struct BucketInfo {
    pub name: String,
    pub creation_date: Option<String>,
}

/// Result of list buckets operation
#[derive(Debug, Clone, Default)]
pub struct ListBucketsOutput {
    pub buckets: Vec<BucketInfo>,
    pub owner_id: Option<String>,
    pub owner_display_name: Option<String>,
}

/// Multipart upload initiation result
#[derive(Debug, Clone)]
pub struct MultipartUpload {
    pub upload_id: String,
    pub bucket: String,
    pub key: String,
}

/// Completed part info for multipart upload
#[derive(Debug, Clone)]
pub struct CompletedPart {
    pub part_number: u32,
    pub etag: String,
}

/// Part info from list parts
#[derive(Debug, Clone)]
pub struct PartInfo {
    pub part_number: u32,
    pub size: u64,
    pub etag: String,
    pub last_modified: Option<String>,
}

/// Result of list parts operation
#[derive(Debug, Clone, Default)]
pub struct ListPartsOutput {
    pub parts: Vec<PartInfo>,
    pub upload_id: String,
    pub bucket: String,
    pub key: String,
    pub is_truncated: bool,
    pub next_part_number_marker: Option<u32>,
}
