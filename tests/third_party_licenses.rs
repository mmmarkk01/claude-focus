//! scripts/third-party-licenses.py, which package-release.sh runs for each
//! release: the licenses of what is in the binary, and of nothing else.

use std::path::Path;
use std::process::Command;

const REPO: &str = env!("CARGO_MANIFEST_DIR");

#[test]
fn lists_what_is_in_the_binary_for_each_cpu() {
    for arch in ["x86_64", "aarch64"] {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("licenses-{arch}-{}", std::process::id()));
        let out = Command::new(Path::new(REPO).join("scripts/third-party-licenses.py"))
            .arg(arch)
            .arg(&dir)
            .output()
            .expect("run third-party-licenses.py");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let read = |name| std::fs::read_to_string(dir.join(name)).expect(name);
        let licenses = read("THIRD-PARTY-LICENSES");
        let rust = read("THIRD-PARTY-LICENSES-RUST.html");
        let _ = std::fs::remove_dir_all(&dir);

        let listed = |name: &str| licenses.contains(&format!("\n  {name} "));
        for name in ["anyhow", "serde_json", "zbus", "musl"] {
            assert!(listed(name), "{arch}: {name} is missing");
        }
        // Only used while compiling, and our own.
        for name in ["syn", "serde_derive", "claude-focus"] {
            assert!(!listed(name), "{arch}: {name} isn't in the binary");
        }
        assert!(licenses.contains("Copyright © 2005-2020 Rich Felker"));
        assert!(rust.contains("Copyright notices for The Rust Standard Library"));
    }
}
