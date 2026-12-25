//! 纪律检查（任务 12 / 47）：src/ 下不出现任何厂商 SDK 依赖与测试专用分支。
//!
//! - 业务层只依赖 provider-neutral 的 [`consult_core::model::gateway::ModelGateway`]；
//! - OpenAI-compatible 协议用通用 HTTP 客户端（reqwest）自实现，**不引厂商模型 SDK**
//!   （openai / anthropic / dashscope / zhipu / ernie / qwen_sdk / langchain 等）；
//! - src/ 下不出现 mock / test-only 分支标记（协议兼容性测试的替身在 tests/）。

use std::path::{Path, PathBuf};

/// 厂商 SDK 黑名单（Cargo 依赖名 / Rust use 路径）。
const VENDOR_SDK_PATTERNS: &[&str] = &[
    "openai",
    "openai_rs",
    "openai-api",
    "anthropic",
    "dashscope",
    "zhipu",
    "zhipuai",
    "ernie",
    "erniebot",
    "qwen_sdk",
    "qwen-api",
    "langchain",
    "llama_index",
    "autogen",
    "semantic_kernel",
    "gemini",
    "claude_sdk",
    "mistral_sdk",
    "cohere_sdk",
];

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().map(|e| e == "rs").unwrap_or(false) {
                out.push(path);
            }
        }
    }
}

#[test]
fn no_vendor_sdk_in_src() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = manifest.join("src");
    let mut files = Vec::new();
    collect_rs_files(&src, &mut files);
    assert!(!files.is_empty(), "src/ 应存在 Rust 文件");

    // 1) Cargo.toml 依赖面：无厂商 SDK crate
    let cargo = std::fs::read_to_string(manifest.join("Cargo.toml")).expect("读 Cargo.toml");
    for pattern in VENDOR_SDK_PATTERNS {
        // 依赖行形态：`name = "version"` 或 `name = { ... }`
        let dep_line = format!("{pattern} =");
        assert!(
            !cargo.contains(&dep_line),
            "Cargo.toml 出现厂商 SDK 依赖「{dep_line}」——业务层不得引用厂商 SDK"
        );
    }

    // 2) src/ 源码面：无厂商 SDK use / 引用
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        for pattern in VENDOR_SDK_PATTERNS {
            // 排除注释里的口径说明（「不引厂商 SDK（openai/anthropic…）」这类纪律描述）
            for (lineno, line) in text.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") || trimmed.starts_with("//!") {
                    continue;
                }
                // use / extern crate / 依赖路径形态
                if (trimmed.starts_with("use ") || trimmed.starts_with("extern crate"))
                    && trimmed.contains(pattern)
                {
                    panic!(
                        "{}:{} 出现厂商 SDK 引用「{pattern}」：{trimmed}",
                        file.display(),
                        lineno + 1
                    );
                }
            }
        }
    }
}

#[test]
fn no_test_only_branches_in_src() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = manifest.join("src");
    let mut files = Vec::new();
    collect_rs_files(&src, &mut files);

    // src/ 下不得出现测试专用分支标记（#[cfg(test)] 与 mock 模块除外——
    // 那是单元测试的正常组织方式；禁止的是「为测试注入的运行时分支」）
    let runtime_branch_markers: &[&str] = &[
        "mock_",
        "_mock",
        "test_only",
        "testonly",
        "fake_gateway",
        "stub_gateway",
        "MockGateway",
        "StubGateway",
        "FakeGateway",
    ];
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        for (lineno, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") || trimmed.starts_with("//!") {
                continue;
            }
            // 跳过 #[cfg(test)] mod tests 内部（单元测试组织，非运行时分支）
            for marker in runtime_branch_markers {
                if trimmed.contains(marker) {
                    panic!(
                        "{}:{} 出现测试专用分支标记「{marker}」：{trimmed}",
                        file.display(),
                        lineno + 1
                    );
                }
            }
        }
    }
}