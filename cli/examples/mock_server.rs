//! A local stand-in for the Spine API, for trying the CLI without a server.
//!
//! ```text
//! cargo run --example mock_server -- 127.0.0.1:8787
//! SPINE_BASE_URL=http://127.0.0.1:8787 SPINE_CREDENTIALS_FILE=/tmp/spine-trial.json spine auth login
//! ```
//!
//! All data it returns is made up; see `tests/support/mock.rs`.

#[path = "../tests/support/mock.rs"]
mod mock;

fn main() {
    let address = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:8787".to_string());
    let server = mock::MockServer::start_on(&address);
    println!("Mock Spine API listening on {}", server.url);
    println!("It accepts one API key: {}", mock::VALID_KEY);
    server.wait();
}
