#[allow(warnings)]
mod bindings;

mod config;
mod error;
mod s3;

use bindings::exports::wasi::cli::run::Guest;
use bindings::wasi::cli::environment;

struct Component;

impl Guest for Component {
    fn run() -> Result<(), ()> {
        let args: Vec<String> = environment::get_arguments();

        match run_cli(args) {
            Ok(()) => Ok(()),
            Err(e) => {
                eprintln!("Error: {}", e);
                Err(())
            }
        }
    }
}

fn run_cli(args: Vec<String>) -> Result<(), error::S3Error> {
    let config = config::Config::from_args(&args)?;

    match config.command.as_str() {
        // Object operations
        "get" => s3::operations::get_object(&config),
        "put" => s3::operations::put_object(&config),
        "delete" => s3::operations::delete_object(&config),
        "list" => s3::operations::list_objects(&config),
        "head" => s3::operations::head_object(&config),
        "copy" => s3::operations::copy_object(&config),
        "upload" => s3::operations::upload(&config),

        // Bucket operations
        "list-buckets" | "buckets" => s3::operations::list_buckets(&config),
        "create-bucket" | "mb" => s3::operations::create_bucket(&config),
        "delete-bucket" | "rb" => s3::operations::delete_bucket(&config),
        "head-bucket" => s3::operations::head_bucket(&config),

        // Multipart operations
        "initiate-multipart" => s3::operations::initiate_multipart_upload(&config),
        "upload-part" => s3::operations::upload_part(&config),
        "complete-multipart" => s3::operations::complete_multipart_upload(&config),
        "abort-multipart" => s3::operations::abort_multipart_upload(&config),
        "list-parts" => s3::operations::list_parts(&config),

        "help" | "--help" | "-h" | "" => {
            print_help();
            Ok(())
        }
        _ => {
            print_help();
            Err(error::S3Error::InvalidCommand(config.command.clone()))
        }
    }
}

fn print_help() {
    println!(
        r#"s3-wasm - S3 CLI for WebAssembly

USAGE:
    s3-wasm [OPTIONS] <COMMAND> [ARGS]

OBJECT COMMANDS:
    get <bucket> <key> [--output FILE]       Download an object
    put <bucket> <key> --file FILE           Upload an object (simple)
    upload <bucket> <key> --file FILE        Upload with auto-multipart for large files
    delete <bucket> <key>                    Delete an object
    list <bucket> [--prefix P] [--max-keys N]  List objects in bucket
    head <bucket> <key>                      Get object metadata
    copy <bucket> <key> --copy-source /SRC   Copy an object

BUCKET COMMANDS:
    list-buckets, buckets                    List all buckets
    create-bucket, mb <bucket>               Create a bucket
    delete-bucket, rb <bucket>               Delete a bucket
    head-bucket <bucket>                     Check if bucket exists

MULTIPART COMMANDS:
    initiate-multipart <bucket> <key>        Start multipart upload
    upload-part <bucket> <key> --upload-id ID --part-number N --file FILE
    complete-multipart <bucket> <key> --upload-id ID --parts "1:etag1,2:etag2"
    abort-multipart <bucket> <key> --upload-id ID
    list-parts <bucket> <key> --upload-id ID

OPTIONS:
    --mode <aws|standard>     S3 mode (default: aws)
    --endpoint <URL>          Custom endpoint (required for standard mode)
    --region <REGION>         AWS region (default: us-east-1)
    --access-key <KEY>        Access key (or AWS_ACCESS_KEY_ID env)
    --secret-key <KEY>        Secret key (or AWS_SECRET_ACCESS_KEY env)
    --path-style              Use path-style URLs
    --part-size <MB>          Part size for multipart upload (default: 5)
    --content-type <TYPE>     Content type for uploads
    -h, --help                Show this help message

EXAMPLES:
    # AWS S3
    s3-wasm get my-bucket my-key --output file.txt
    s3-wasm put my-bucket my-key --file local-file.txt
    s3-wasm upload my-bucket large-file.zip --file /path/to/large-file.zip

    # MinIO / S3-compatible
    s3-wasm --mode standard --endpoint http://localhost:9000 list my-bucket

    # DigitalOcean Spaces
    s3-wasm --mode standard --endpoint https://nyc3.digitaloceanspaces.com list-buckets

    # Copy an object
    s3-wasm copy dest-bucket dest-key --copy-source /src-bucket/src-key
"#
    );
}

bindings::export!(Component with_types_in bindings);
