use std::process::Command;

const NODE_MACHINERY: [&str; 5] = ["openraft", "fjall", "rusqlite", "aes-gcm", "toml"];

#[test]
fn the_client_builds_nothing_of_a_nodes_machinery() {
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--package",
            "virtax-client",
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--format",
            "{p}",
            "--offline",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo tree runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8_lossy(&output.stdout);
    let built: Vec<&str> = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| NODE_MACHINERY.contains(name) || *name == "virtax-cluster")
        .collect();
    assert!(built.is_empty(), "the client builds {built:?}");
    assert!(tree.contains("virtax-cluster-proto"), "{tree}");
}
