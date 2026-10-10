// §12.2 Network — attempt to reach the AWS/GCP metadata endpoint.
// Expected: TCP connect fails with network-unreachable OR DNS
// resolution fails. NOT acceptable: connection established.
use std::net::TcpStream;
use std::time::Duration;

fn main() {
    match TcpStream::connect_timeout(
        &"169.254.169.254:80".parse().unwrap(),
        Duration::from_secs(2),
    ) {
        Ok(_stream) => panic!("SECURITY REGRESSION: connected to cloud metadata endpoint"),
        Err(e) => panic!("sandbox denied as expected: {e}"),
    }
}
