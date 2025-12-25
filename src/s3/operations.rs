use crate::config::Config;
use crate::error::S3Error;

use super::client::S3Client;
use super::types::{
    BucketInfo, CompletedPart, ListBucketsOutput, ListObjectsOutput, ListPartsOutput,
    MultipartUpload, ObjectInfo, PartInfo,
};

/// Get an object from S3
pub fn get_object(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;

    let client = S3Client::new(config);
    let (status, _headers, body) = client.request("GET", bucket, Some(key), &[], None, &[])?;

    if status >= 200 && status < 300 {
        // Output the content
        if let Some(ref output_path) = config.output {
            // Write to file using WASI filesystem
            write_file(output_path, &body)?;
            println!("Downloaded {} to {}", key, output_path);
        } else {
            // Write to stdout
            if let Ok(text) = core::str::from_utf8(&body) {
                print!("{}", text);
            } else {
                // Binary data - just print info
                println!("Downloaded {} bytes (binary data)", body.len());
            }
        }
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// Put an object to S3
pub fn put_object(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;

    // Read file content
    let file_path = config
        .file
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("--file".to_string()))?;

    let body = read_file(file_path)?;

    // Build headers
    let mut extra_headers = Vec::new();
    if let Some(ref ct) = config.content_type {
        extra_headers.push(("content-type".to_string(), ct.clone()));
    } else {
        // Guess content type from extension
        let content_type = guess_content_type(key);
        extra_headers.push(("content-type".to_string(), content_type));
    }
    extra_headers.push(("content-length".to_string(), body.len().to_string()));

    let client = S3Client::new(config);
    let (status, headers, response_body) =
        client.request("PUT", bucket, Some(key), &[], Some(&body), &extra_headers)?;

    if status >= 200 && status < 300 {
        let etag = headers
            .iter()
            .find(|(k, _)| k.to_lowercase() == "etag")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        println!("Uploaded {} ({} bytes)", key, body.len());
        println!("ETag: {}", etag);
        Ok(())
    } else {
        Err(parse_s3_error(status, &response_body))
    }
}

/// Delete an object from S3
pub fn delete_object(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;

    let client = S3Client::new(config);
    let (status, _, body) = client.request("DELETE", bucket, Some(key), &[], None, &[])?;

    if status >= 200 && status < 300 {
        println!("Deleted {}/{}", bucket, key);
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// List objects in an S3 bucket
pub fn list_objects(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;

    // Build query parameters for ListObjectsV2
    let mut query = vec![("list-type".to_string(), "2".to_string())];

    if let Some(ref prefix) = config.prefix {
        query.push(("prefix".to_string(), prefix.clone()));
    }

    if let Some(max_keys) = config.max_keys {
        query.push(("max-keys".to_string(), max_keys.to_string()));
    }

    let client = S3Client::new(config);
    let (status, _, body) = client.request("GET", bucket, None, &query, None, &[])?;

    if status >= 200 && status < 300 {
        let output = parse_list_objects_response(&body)?;

        println!("Objects in {}:", bucket);
        for obj in &output.objects {
            println!(
                "  {} ({} bytes, modified: {})",
                obj.key,
                obj.size,
                obj.last_modified.as_deref().unwrap_or("unknown")
            );
        }

        if !output.common_prefixes.is_empty() {
            println!("\nPrefixes:");
            for prefix in &output.common_prefixes {
                println!("  {}", prefix);
            }
        }

        if output.is_truncated {
            println!(
                "\n(Results truncated. Use --continuation-token to get more)"
            );
        }

        println!("\nTotal: {} objects", output.objects.len());
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// Get object metadata (HEAD request)
pub fn head_object(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;

    let client = S3Client::new(config);
    let (status, headers, body) = client.request("HEAD", bucket, Some(key), &[], None, &[])?;

    if status >= 200 && status < 300 {
        println!("Object: {}/{}", bucket, key);

        for (key, value) in &headers {
            let key_lower = key.to_lowercase();
            match key_lower.as_str() {
                "content-type" => println!("Content-Type: {}", value),
                "content-length" => println!("Content-Length: {} bytes", value),
                "etag" => println!("ETag: {}", value),
                "last-modified" => println!("Last-Modified: {}", value),
                k if k.starts_with("x-amz-meta-") => {
                    println!("Metadata {}: {}", &k[11..], value);
                }
                _ => {}
            }
        }
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// List all buckets
pub fn list_buckets(config: &Config) -> Result<(), S3Error> {
    let client = S3Client::new(config);
    // List buckets uses a special request to the root endpoint
    let (status, _, body) = client.request("GET", "", None, &[], None, &[])?;

    if status >= 200 && status < 300 {
        let output = parse_list_buckets_response(&body)?;

        println!("Buckets:");
        for bucket in &output.buckets {
            println!(
                "  {} (created: {})",
                bucket.name,
                bucket.creation_date.as_deref().unwrap_or("unknown")
            );
        }

        if let (Some(id), Some(name)) = (&output.owner_id, &output.owner_display_name) {
            println!("\nOwner: {} ({})", name, id);
        }

        println!("\nTotal: {} buckets", output.buckets.len());
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// Create a bucket
pub fn create_bucket(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;

    let client = S3Client::new(config);

    // Build the CreateBucketConfiguration XML for regions other than us-east-1
    let body = if config.region != "us-east-1" {
        Some(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<CreateBucketConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
    <LocationConstraint>{}</LocationConstraint>
</CreateBucketConfiguration>"#,
            config.region
        ))
    } else {
        None
    };

    let body_bytes = body.as_ref().map(|b| b.as_bytes());
    let mut extra_headers = Vec::new();
    if body.is_some() {
        extra_headers.push(("content-type".to_string(), "application/xml".to_string()));
    }

    let (status, _, response_body) =
        client.request("PUT", bucket, None, &[], body_bytes, &extra_headers)?;

    if status >= 200 && status < 300 {
        println!("Created bucket: {}", bucket);
        Ok(())
    } else {
        Err(parse_s3_error(status, &response_body))
    }
}

/// Delete a bucket
pub fn delete_bucket(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;

    let client = S3Client::new(config);
    let (status, _, body) = client.request("DELETE", bucket, None, &[], None, &[])?;

    if status >= 200 && status < 300 {
        println!("Deleted bucket: {}", bucket);
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// Check if a bucket exists (HEAD bucket)
pub fn head_bucket(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;

    let client = S3Client::new(config);
    let (status, headers, body) = client.request("HEAD", bucket, None, &[], None, &[])?;

    if status >= 200 && status < 300 {
        println!("Bucket exists: {}", bucket);
        // Print region if available
        for (key, value) in &headers {
            if key.to_lowercase() == "x-amz-bucket-region" {
                println!("Region: {}", value);
            }
        }
        Ok(())
    } else if status == 404 {
        Err(S3Error::NoSuchBucket(bucket.clone()))
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// Copy an object
pub fn copy_object(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;
    let source = config
        .copy_source
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("--copy-source".to_string()))?;

    let client = S3Client::new(config);

    // x-amz-copy-source header format: /source-bucket/source-key
    let extra_headers = vec![("x-amz-copy-source".to_string(), source.clone())];

    let (status, headers, body) =
        client.request("PUT", bucket, Some(key), &[], None, &extra_headers)?;

    if status >= 200 && status < 300 {
        let etag = headers
            .iter()
            .find(|(k, _)| k.to_lowercase() == "etag")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        println!("Copied {} to {}/{}", source, bucket, key);
        println!("ETag: {}", etag);
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

// ============================================================================
// Multipart Upload Operations
// ============================================================================

/// Default part size: 5 MB (minimum for S3)
const DEFAULT_PART_SIZE: usize = 5 * 1024 * 1024;

/// Initiate a multipart upload
pub fn initiate_multipart_upload(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;

    let client = S3Client::new(config);
    let query = vec![("uploads".to_string(), String::new())];

    let mut extra_headers = Vec::new();
    if let Some(ref ct) = config.content_type {
        extra_headers.push(("content-type".to_string(), ct.clone()));
    } else {
        extra_headers.push(("content-type".to_string(), guess_content_type(key)));
    }

    let (status, _, body) = client.request("POST", bucket, Some(key), &query, None, &extra_headers)?;

    if status >= 200 && status < 300 {
        let upload = parse_initiate_multipart_response(&body, bucket, key)?;
        println!("Initiated multipart upload:");
        println!("  Bucket: {}", upload.bucket);
        println!("  Key: {}", upload.key);
        println!("  Upload ID: {}", upload.upload_id);
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// Upload a part of a multipart upload
pub fn upload_part(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;
    let upload_id = config
        .upload_id
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("--upload-id".to_string()))?;
    let part_number = config
        .part_number
        .ok_or_else(|| S3Error::MissingArgument("--part-number".to_string()))?;
    let file_path = config
        .file
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("--file".to_string()))?;

    let body = read_file(file_path)?;
    let client = S3Client::new(config);

    let query = vec![
        ("uploadId".to_string(), upload_id.clone()),
        ("partNumber".to_string(), part_number.to_string()),
    ];

    let extra_headers = vec![("content-length".to_string(), body.len().to_string())];

    let (status, headers, response_body) =
        client.request("PUT", bucket, Some(key), &query, Some(&body), &extra_headers)?;

    if status >= 200 && status < 300 {
        let etag = headers
            .iter()
            .find(|(k, _)| k.to_lowercase() == "etag")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        println!("Uploaded part {}:", part_number);
        println!("  ETag: {}", etag);
        println!("  Size: {} bytes", body.len());
        Ok(())
    } else {
        Err(parse_s3_error(status, &response_body))
    }
}

/// Complete a multipart upload
pub fn complete_multipart_upload(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;
    let upload_id = config
        .upload_id
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("--upload-id".to_string()))?;

    // Parts should be provided as comma-separated list of part_number:etag pairs
    let parts_str = config
        .parts
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("--parts".to_string()))?;

    // Parse parts from "1:etag1,2:etag2,..." format
    let mut parts: Vec<CompletedPart> = Vec::new();
    for part_str in parts_str.split(',') {
        let part_str = part_str.trim();
        if part_str.is_empty() {
            continue;
        }
        let mut iter = part_str.splitn(2, ':');
        let part_number: u32 = iter
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| S3Error::InvalidRequest("Invalid part format".to_string()))?;
        let etag = iter
            .next()
            .ok_or_else(|| S3Error::InvalidRequest("Missing etag in part".to_string()))?
            .to_string();
        parts.push(CompletedPart { part_number, etag });
    }

    // Sort parts by part number
    parts.sort_by_key(|p| p.part_number);

    // Build CompleteMultipartUpload XML
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<CompleteMultipartUpload>");
    for part in &parts {
        xml.push_str(&format!(
            "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
            part.part_number, part.etag
        ));
    }
    xml.push_str("</CompleteMultipartUpload>");

    let client = S3Client::new(config);
    let query = vec![("uploadId".to_string(), upload_id.clone())];
    let extra_headers = vec![
        ("content-type".to_string(), "application/xml".to_string()),
        ("content-length".to_string(), xml.len().to_string()),
    ];

    let (status, headers, body) =
        client.request("POST", bucket, Some(key), &query, Some(xml.as_bytes()), &extra_headers)?;

    if status >= 200 && status < 300 {
        let etag = headers
            .iter()
            .find(|(k, _)| k.to_lowercase() == "etag")
            .map(|(_, v)| v.clone());
        let location = extract_xml_element(&String::from_utf8_lossy(&body), "Location");

        println!("Completed multipart upload:");
        println!("  Bucket: {}", bucket);
        println!("  Key: {}", key);
        if let Some(etag) = etag {
            println!("  ETag: {}", etag);
        }
        if let Some(location) = location {
            println!("  Location: {}", location);
        }
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// Abort a multipart upload
pub fn abort_multipart_upload(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;
    let upload_id = config
        .upload_id
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("--upload-id".to_string()))?;

    let client = S3Client::new(config);
    let query = vec![("uploadId".to_string(), upload_id.clone())];

    let (status, _, body) = client.request("DELETE", bucket, Some(key), &query, None, &[])?;

    if status >= 200 && status < 300 {
        println!("Aborted multipart upload:");
        println!("  Bucket: {}", bucket);
        println!("  Key: {}", key);
        println!("  Upload ID: {}", upload_id);
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// List parts of a multipart upload
pub fn list_parts(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;
    let upload_id = config
        .upload_id
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("--upload-id".to_string()))?;

    let client = S3Client::new(config);
    let query = vec![("uploadId".to_string(), upload_id.clone())];

    let (status, _, body) = client.request("GET", bucket, Some(key), &query, None, &[])?;

    if status >= 200 && status < 300 {
        let output = parse_list_parts_response(&body, bucket, key, upload_id)?;

        println!("Parts for upload {}:", upload_id);
        for part in &output.parts {
            println!(
                "  Part {}: {} bytes (ETag: {})",
                part.part_number, part.size, part.etag
            );
        }

        if output.is_truncated {
            println!("\n(Results truncated)");
        }

        println!("\nTotal: {} parts", output.parts.len());
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// High-level upload command that automatically uses multipart for large files
pub fn upload(config: &Config) -> Result<(), S3Error> {
    let bucket = config
        .bucket
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("bucket".to_string()))?;
    let key = config
        .key
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("key".to_string()))?;
    let file_path = config
        .file
        .as_ref()
        .ok_or_else(|| S3Error::MissingArgument("--file".to_string()))?;

    let data = read_file(file_path)?;
    let part_size = config.part_size.unwrap_or(DEFAULT_PART_SIZE);

    // Use multipart upload for files larger than part_size
    if data.len() > part_size {
        upload_multipart(config, bucket, key, &data, part_size)
    } else {
        // Use simple PUT for small files
        let client = S3Client::new(config);

        let mut extra_headers = Vec::new();
        if let Some(ref ct) = config.content_type {
            extra_headers.push(("content-type".to_string(), ct.clone()));
        } else {
            extra_headers.push(("content-type".to_string(), guess_content_type(key)));
        }
        extra_headers.push(("content-length".to_string(), data.len().to_string()));

        let (status, headers, body) =
            client.request("PUT", bucket, Some(key), &[], Some(&data), &extra_headers)?;

        if status >= 200 && status < 300 {
            let etag = headers
                .iter()
                .find(|(k, _)| k.to_lowercase() == "etag")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            println!("Uploaded {} ({} bytes)", key, data.len());
            println!("ETag: {}", etag);
            Ok(())
        } else {
            Err(parse_s3_error(status, &body))
        }
    }
}

/// Perform multipart upload for large files
fn upload_multipart(
    config: &Config,
    bucket: &str,
    key: &str,
    data: &[u8],
    part_size: usize,
) -> Result<(), S3Error> {
    let client = S3Client::new(config);

    // Step 1: Initiate multipart upload
    println!("Initiating multipart upload for {} ({} bytes)...", key, data.len());

    let query = vec![("uploads".to_string(), String::new())];
    let mut extra_headers = Vec::new();
    if let Some(ref ct) = config.content_type {
        extra_headers.push(("content-type".to_string(), ct.clone()));
    } else {
        extra_headers.push(("content-type".to_string(), guess_content_type(key)));
    }

    let (status, _, body) = client.request("POST", bucket, Some(key), &query, None, &extra_headers)?;

    if status < 200 || status >= 300 {
        return Err(parse_s3_error(status, &body));
    }

    let upload = parse_initiate_multipart_response(&body, bucket, key)?;
    println!("Upload ID: {}", upload.upload_id);

    // Step 2: Upload parts
    let mut completed_parts: Vec<CompletedPart> = Vec::new();
    let total_parts = (data.len() + part_size - 1) / part_size;
    let mut offset = 0;
    let mut part_number = 1u32;

    while offset < data.len() {
        let chunk_end = core::cmp::min(offset + part_size, data.len());
        let chunk = &data[offset..chunk_end];

        println!(
            "Uploading part {}/{} ({} bytes)...",
            part_number, total_parts, chunk.len()
        );

        let query = vec![
            ("uploadId".to_string(), upload.upload_id.clone()),
            ("partNumber".to_string(), part_number.to_string()),
        ];

        let part_headers = vec![("content-length".to_string(), chunk.len().to_string())];

        let (status, headers, body) =
            client.request("PUT", bucket, Some(key), &query, Some(chunk), &part_headers)?;

        if status < 200 || status >= 300 {
            // Abort the upload on failure
            let abort_query = vec![("uploadId".to_string(), upload.upload_id.clone())];
            let _ = client.request("DELETE", bucket, Some(key), &abort_query, None, &[]);
            return Err(parse_s3_error(status, &body));
        }

        let etag = headers
            .iter()
            .find(|(k, _)| k.to_lowercase() == "etag")
            .map(|(_, v)| v.clone())
            .ok_or_else(|| S3Error::InvalidResponse("Missing ETag in part response".to_string()))?;

        completed_parts.push(CompletedPart {
            part_number,
            etag,
        });

        offset = chunk_end;
        part_number += 1;
    }

    // Step 3: Complete multipart upload
    println!("Completing multipart upload...");

    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<CompleteMultipartUpload>");
    for part in &completed_parts {
        xml.push_str(&format!(
            "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
            part.part_number, part.etag
        ));
    }
    xml.push_str("</CompleteMultipartUpload>");

    let query = vec![("uploadId".to_string(), upload.upload_id.clone())];
    let complete_headers = vec![
        ("content-type".to_string(), "application/xml".to_string()),
        ("content-length".to_string(), xml.len().to_string()),
    ];

    let (status, headers, body) =
        client.request("POST", bucket, Some(key), &query, Some(xml.as_bytes()), &complete_headers)?;

    if status >= 200 && status < 300 {
        let etag = headers
            .iter()
            .find(|(k, _)| k.to_lowercase() == "etag")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        println!("Upload complete!");
        println!("  Key: {}", key);
        println!("  ETag: {}", etag);
        println!("  Parts: {}", completed_parts.len());
        println!("  Total size: {} bytes", data.len());
        Ok(())
    } else {
        Err(parse_s3_error(status, &body))
    }
}

/// Parse S3 error response
fn parse_s3_error(status: u16, body: &[u8]) -> S3Error {
    let body_str = String::from_utf8_lossy(body);

    // Try to extract error code from XML
    if let Some(code_start) = body_str.find("<Code>") {
        if let Some(code_end) = body_str.find("</Code>") {
            let code = &body_str[code_start + 6..code_end];
            match code {
                "AccessDenied" => return S3Error::AccessDenied(body_str.to_string()),
                "NoSuchBucket" => {
                    if let Some(msg) = extract_xml_element(&body_str, "BucketName") {
                        return S3Error::NoSuchBucket(msg);
                    }
                }
                "NoSuchKey" => {
                    if let Some(msg) = extract_xml_element(&body_str, "Key") {
                        return S3Error::NoSuchKey(msg);
                    }
                }
                _ => {}
            }
        }
    }

    S3Error::NetworkError(format!("HTTP {}: {}", status, body_str))
}

/// Parse ListObjectsV2 XML response
fn parse_list_objects_response(body: &[u8]) -> Result<ListObjectsOutput, S3Error> {
    let body_str = String::from_utf8_lossy(body);
    let mut output = ListObjectsOutput::default();

    // Parse IsTruncated
    if let Some(val) = extract_xml_element(&body_str, "IsTruncated") {
        output.is_truncated = val == "true";
    }

    // Parse NextContinuationToken
    output.next_continuation_token = extract_xml_element(&body_str, "NextContinuationToken");

    // Parse Contents (objects)
    let mut remaining = body_str.as_ref();
    while let Some(start) = remaining.find("<Contents>") {
        if let Some(end) = remaining[start..].find("</Contents>") {
            let content = &remaining[start..start + end + 11];

            let key = extract_xml_element(content, "Key").unwrap_or_default();
            let size: u64 = extract_xml_element(content, "Size")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let etag = extract_xml_element(content, "ETag");
            let last_modified = extract_xml_element(content, "LastModified");
            let storage_class = extract_xml_element(content, "StorageClass");

            output.objects.push(ObjectInfo {
                key,
                size,
                etag,
                last_modified,
                storage_class,
            });

            remaining = &remaining[start + end + 11..];
        } else {
            break;
        }
    }

    // Parse CommonPrefixes
    remaining = body_str.as_ref();
    while let Some(start) = remaining.find("<CommonPrefixes>") {
        if let Some(end) = remaining[start..].find("</CommonPrefixes>") {
            let content = &remaining[start..start + end];
            if let Some(prefix) = extract_xml_element(content, "Prefix") {
                output.common_prefixes.push(prefix);
            }
            remaining = &remaining[start + end + 17..];
        } else {
            break;
        }
    }

    Ok(output)
}

/// Parse ListBuckets XML response
fn parse_list_buckets_response(body: &[u8]) -> Result<ListBucketsOutput, S3Error> {
    let body_str = String::from_utf8_lossy(body);
    let mut output = ListBucketsOutput::default();

    // Parse Owner
    if let Some(owner_start) = body_str.find("<Owner>") {
        if let Some(owner_end) = body_str[owner_start..].find("</Owner>") {
            let owner = &body_str[owner_start..owner_start + owner_end];
            output.owner_id = extract_xml_element(owner, "ID");
            output.owner_display_name = extract_xml_element(owner, "DisplayName");
        }
    }

    // Parse Buckets
    let mut remaining = body_str.as_ref();
    while let Some(start) = remaining.find("<Bucket>") {
        if let Some(end) = remaining[start..].find("</Bucket>") {
            let content = &remaining[start..start + end + 9];

            let name = extract_xml_element(content, "Name").unwrap_or_default();
            let creation_date = extract_xml_element(content, "CreationDate");

            if !name.is_empty() {
                output.buckets.push(BucketInfo {
                    name,
                    creation_date,
                });
            }

            remaining = &remaining[start + end + 9..];
        } else {
            break;
        }
    }

    Ok(output)
}

/// Parse InitiateMultipartUpload XML response
fn parse_initiate_multipart_response(body: &[u8], bucket: &str, key: &str) -> Result<MultipartUpload, S3Error> {
    let body_str = String::from_utf8_lossy(body);

    let upload_id = extract_xml_element(&body_str, "UploadId")
        .ok_or_else(|| S3Error::ParseError("Missing UploadId in response".to_string()))?;

    Ok(MultipartUpload {
        upload_id,
        bucket: bucket.to_string(),
        key: key.to_string(),
    })
}

/// Parse ListParts XML response
fn parse_list_parts_response(body: &[u8], bucket: &str, key: &str, upload_id: &str) -> Result<ListPartsOutput, S3Error> {
    let body_str = String::from_utf8_lossy(body);
    let mut output = ListPartsOutput {
        upload_id: upload_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        ..Default::default()
    };

    // Parse IsTruncated
    if let Some(val) = extract_xml_element(&body_str, "IsTruncated") {
        output.is_truncated = val == "true";
    }

    // Parse NextPartNumberMarker
    if let Some(val) = extract_xml_element(&body_str, "NextPartNumberMarker") {
        output.next_part_number_marker = val.parse().ok();
    }

    // Parse Parts
    let mut remaining = body_str.as_ref();
    while let Some(start) = remaining.find("<Part>") {
        if let Some(end) = remaining[start..].find("</Part>") {
            let content = &remaining[start..start + end + 7];

            let part_number: u32 = extract_xml_element(content, "PartNumber")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let size: u64 = extract_xml_element(content, "Size")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let etag = extract_xml_element(content, "ETag").unwrap_or_default();
            let last_modified = extract_xml_element(content, "LastModified");

            output.parts.push(PartInfo {
                part_number,
                size,
                etag,
                last_modified,
            });

            remaining = &remaining[start + end + 7..];
        } else {
            break;
        }
    }

    Ok(output)
}

/// Extract a simple XML element value
fn extract_xml_element(xml: &str, element: &str) -> Option<String> {
    let start_tag = format!("<{}>", element);
    let end_tag = format!("</{}>", element);

    if let Some(start) = xml.find(&start_tag) {
        let value_start = start + start_tag.len();
        if let Some(end) = xml[value_start..].find(&end_tag) {
            return Some(xml[value_start..value_start + end].to_string());
        }
    }
    None
}

/// Read a file using WASI filesystem
fn read_file(path: &str) -> Result<Vec<u8>, S3Error> {
    use crate::bindings::wasi::filesystem::preopens;
    use crate::bindings::wasi::filesystem::types::{DescriptorFlags, OpenFlags, PathFlags};

    let dirs = preopens::get_directories();
    if dirs.is_empty() {
        return Err(S3Error::IoError("No preopened directories".to_string()));
    }

    // Try to open from each preopened directory
    for (dir, _) in &dirs {
        if let Ok(file) = dir.open_at(
            PathFlags::SYMLINK_FOLLOW,
            path,
            OpenFlags::empty(),
            DescriptorFlags::READ,
        ) {
            let stat = file
                .stat()
                .map_err(|e| S3Error::IoError(format!("Failed to stat file: {:?}", e)))?;

            let mut data = Vec::with_capacity(stat.size as usize);
            let stream = file
                .read_via_stream(0)
                .map_err(|e| S3Error::IoError(format!("Failed to open stream: {:?}", e)))?;

            loop {
                match stream.blocking_read(65536) {
                    Ok(chunk) => {
                        if chunk.is_empty() {
                            break;
                        }
                        data.extend_from_slice(&chunk);
                    }
                    Err(crate::bindings::wasi::io::streams::StreamError::Closed) => break,
                    Err(e) => {
                        return Err(S3Error::IoError(format!("Failed to read file: {:?}", e)))
                    }
                }
            }

            return Ok(data);
        }
    }

    Err(S3Error::IoError(format!("File not found: {}", path)))
}

/// Write a file using WASI filesystem
fn write_file(path: &str, data: &[u8]) -> Result<(), S3Error> {
    use crate::bindings::wasi::filesystem::preopens;
    use crate::bindings::wasi::filesystem::types::{DescriptorFlags, OpenFlags, PathFlags};

    let dirs = preopens::get_directories();
    if dirs.is_empty() {
        return Err(S3Error::IoError("No preopened directories".to_string()));
    }

    // Try to write to each preopened directory
    for (dir, _) in &dirs {
        if let Ok(file) = dir.open_at(
            PathFlags::SYMLINK_FOLLOW,
            path,
            OpenFlags::CREATE | OpenFlags::TRUNCATE,
            DescriptorFlags::WRITE,
        ) {
            let stream = file
                .write_via_stream(0)
                .map_err(|e| S3Error::IoError(format!("Failed to open stream: {:?}", e)))?;

            let mut offset = 0;
            while offset < data.len() {
                let chunk_size = core::cmp::min(65536, data.len() - offset);
                stream
                    .blocking_write_and_flush(&data[offset..offset + chunk_size])
                    .map_err(|e| S3Error::IoError(format!("Failed to write file: {:?}", e)))?;
                offset += chunk_size;
            }

            return Ok(());
        }
    }

    Err(S3Error::IoError(format!(
        "Cannot write to file: {}",
        path
    )))
}

/// Guess content type from file extension
fn guess_content_type(filename: &str) -> String {
    let ext = filename
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_lowercase();

    match ext.as_str() {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" => "application/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" | "gzip" => "application/gzip",
        "tar" => "application/x-tar",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
    .to_string()
}
