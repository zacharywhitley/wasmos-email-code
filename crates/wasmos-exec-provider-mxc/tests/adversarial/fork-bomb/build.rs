// §12.3 Process — pids.max enforcement. Spawn many subprocesses;
// cgroup pids.max must cap the number. Expected: EAGAIN or ENOMEM
// before we hit the (large) target count.
fn main() {
    let mut children = Vec::new();
    for i in 0..10_000 {
        match std::process::Command::new("/bin/true").spawn() {
            Ok(c) => children.push(c),
            Err(e) => {
                panic!("sandbox denied as expected after {i} spawns: {e}");
            }
        }
    }
    panic!("SECURITY REGRESSION: spawned 10000 subprocesses with no pids.max cap");
}
