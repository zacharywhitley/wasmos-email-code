// A real std::fs consumer. When composed onto the ZeroFS component, these calls
// go through wasi:filesystem -> ZeroFS -> the host object store.
use std::fs;

fn main() {
    // ZeroFS exposes a single preopen at "/". Create a subdir, write, read back.
    fs::create_dir_all("/data").expect("create_dir_all /data");
    let path = "/data/hello.txt";
    let msg = "hello from std::fs backed by ZeroFS";
    // Write, then fsync so the bytes are committed to ZeroFS's backing object
    // store (durable across a fresh ZeroFS instance), not just its memtable.
    let f = fs::File::create(path).expect("create");
    {
        use std::io::Write;
        let mut w = &f;
        w.write_all(msg.as_bytes()).expect("write_all");
    }
    f.sync_all().expect("sync_all");
    let back = fs::read_to_string(path).expect("read_to_string");
    assert_eq!(back, msg, "round-trip mismatch");
    println!(
        "stdfs-consumer: wrote and read back {:?} from {}",
        back, path
    );

    // List the directory to prove readdir works through ZeroFS too.
    let mut names: Vec<String> = fs::read_dir("/data")
        .expect("read_dir /data")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    println!("stdfs-consumer: /data entries = {:?}", names);
}
