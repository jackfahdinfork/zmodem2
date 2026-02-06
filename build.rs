// SPDX-License-Identifier: GPL-3-0-or-later
// Copyright (c) 2017-2020 Alexey Arbuzov
// Copyright (c) 2023-2025 Jarkko Sakkinen

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=OUT_DIR");
    println!("cargo:rerun-if-env-changed=LRZSZ_RZ_BIN");
    println!("cargo:rerun-if-env-changed=LRZSZ_SZ_BIN");
    println!("cargo:rustc-check-cfg=cfg(host_has_rzsz)");
    println!("cargo:rustc-check-cfg=cfg(feature, values(\"integration_test\"))");

    let rz = find_prog("LRZSZ_RZ_BIN", &["rz", "lrzsz-rz"]);
    let sz = find_prog("LRZSZ_SZ_BIN", &["sz", "lrzsz-sz"]);

    if rz.is_some() && sz.is_some() {
        println!("cargo:rustc-cfg=host_has_rzsz");
    } else {
        println!("cargo:warning=rz/sz not found in PATH, skipping integration tests");
    }
}

fn find_prog(env_var: &str, candidates: &[&str]) -> Option<PathBuf> {
    if let Ok(path) = env::var(env_var) {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Some(p);
        }
    }

    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        for &name in candidates {
            let full = dir.join(name);
            if full.is_file() {
                return Some(full);
            }
        }
    }

    None
}
