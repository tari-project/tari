// Copyright 2026. The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

#![cfg(unix)]

use std::{
    fs::{self, File},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use tari_common::{configuration::Network, network_check::is_network_choice_valid};
use tempfile::tempdir;

fn test_network() -> String {
    [Network::LocalNet, Network::NextNet, Network::StageNet]
        .into_iter()
        .find(|n| is_network_choice_valid(*n).is_ok())
        .expect("no valid network for this build")
        .to_string()
}

fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(200));
    }
    false
}

/// Kills and reaps the node if the test panics, so a failure does not leave it running.
struct NodeGuard(Child);

impl Drop for NodeGuard {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

fn spawn_node(base_path: &Path, stdout_file: &Path, network: &str, watch: Option<&str>) -> NodeGuard {
    // With the `dhat-heap` feature the node writes its heap profile into the working directory on exit.
    let init = Command::new(env!("CARGO_BIN_EXE_minotari_node"))
        .current_dir(base_path)
        .args(["--init", "--non-interactive-mode", "--network", network, "--base-path"])
        .arg(base_path)
        .output()
        .expect("failed to run minotari_node --init");
    assert!(init.status.success(), "minotari_node --init failed: {init:?}");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_minotari_node"));
    cmd.current_dir(base_path)
        .args(["--non-interactive-mode", "--network", network, "--base-path"])
        .arg(base_path)
        .args([
            "-p",
            "base_node.p2p.transport.type=tcp",
            "-p",
            "base_node.p2p.transport.tcp.listener_address=/ip4/127.0.0.1/tcp/0",
            "-p",
            "base_node.p2p.public_addresses=/ip4/127.0.0.1/tcp/1",
            "-p",
            "base_node.grpc_enabled=false",
            "-p",
            "base_node.http_wallet_query_service.port=0",
            "-p",
            "base_node.http_wallet_query_service.listen_ip=127.0.0.1",
        ])
        .stdout(File::create(stdout_file).unwrap())
        .stderr(Stdio::null());
    if let Some(line) = watch {
        cmd.args(["--watch", line]);
    }
    NodeGuard(cmd.spawn().expect("failed to spawn minotari_node"))
}

fn assert_sigint_shuts_down(watch: Option<&str>) {
    let network = test_network();
    let temp_dir = tempdir().unwrap();
    let stdout_file = temp_dir.path().join("stdout.txt");
    let mut node = spawn_node(temp_dir.path(), &stdout_file, &network, watch);

    // Printed once the CLI loop has taken over SIGINT.
    let started = wait_until(Duration::from_secs(120), || {
        fs::read_to_string(&stdout_file).is_ok_and(|out| out.contains("Node started in non-interactive mode"))
    });
    assert!(started, "node did not start");

    let kill = Command::new("kill")
        .args(["-INT", &node.0.id().to_string()])
        .status()
        .unwrap();
    assert!(kill.success());

    let mut status = None;
    wait_until(Duration::from_secs(60), || {
        status = node.0.try_wait().unwrap();
        status.is_some()
    });
    let status = status.expect("node ignored SIGINT in non-interactive mode");
    assert!(status.success(), "node exited with {status:?}");
}

#[test]
fn sigint_shuts_down_non_interactive_node() {
    assert_sigint_shuts_down(None);
}

#[test]
fn sigint_shuts_down_non_interactive_node_with_invalid_watch_command() {
    assert_sigint_shuts_down(Some("not-a-command"));
}
