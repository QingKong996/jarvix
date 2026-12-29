use super::*;
use std::{
    io::Write,
    process::{Command, Stdio},
};

#[tokio::test]
async fn rpc_handshake_over_stdio() {
    const MODE: &str = "JARVIX_TEST_RPC_SERVER";
    if let Ok(mode) = std::env::var(MODE) {
        let home = tempfile::tempdir().unwrap();
        let directory = crate::Directory::at(home.path());
        if mode == "directory" {
            serve_directory(directory).await.unwrap();
        } else {
            serve_stdio(directory.settings_client().unwrap())
                .await
                .unwrap();
        }
        return;
    }

    for (mode, method) in [("directory", "project/list"), ("session", "state/snapshot")] {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "rpc::tests::stdio::rpc_handshake_over_stdio",
                "--nocapture",
                "--quiet",
            ])
            .env(MODE, mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let init = json!({"protocolVersion":VERSION});
        for (id, (method, params)) in [
            ("shutdown", json!({})),
            ("initialize", json!({"protocolVersion":VERSION + 1})),
            ("initialize", init.clone()),
            ("initialize", init),
            (method, json!({})),
            ("shutdown", json!({})),
            (method, json!({})),
        ]
        .into_iter()
        .enumerate()
        {
            let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
            writeln!(input, "{request}").unwrap();
        }
        drop(input);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let stdout = String::from_utf8(output.stdout).unwrap();
        let frames: Vec<Value> = stdout
            .lines()
            .filter_map(|line| serde_json::from_str(&line[line.find('{')?..]).ok())
            .collect();
        assert_eq!(frames.len(), 6, "{mode}: {stdout}");
        assert_eq!(frames[0]["error"]["code"], -32001);
        assert_eq!(frames[1]["error"]["code"], -32004);
        assert_eq!(frames[2]["result"]["protocolVersion"], VERSION);
        assert_eq!(frames[3]["error"]["code"], -32002);
        assert!(frames[4].get("result").is_some(), "{}", frames[4]);
        assert_eq!(frames[5], json!({"jsonrpc":"2.0","id":5,"result":null}));
    }
}
