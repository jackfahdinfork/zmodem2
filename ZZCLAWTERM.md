# ZzClawTerm 的 ZMODEM 补丁

[组织仓](https://github.com/jackfahdinfork/zmodem2) 的 `main` 跟踪
[Codeberg 原仓](https://codeberg.org/jarkko/zmodem2)，产品分支为 `zzclawterm`。
本轮基线是 0.8.0（`be3b6a930bd59be622c476b3448b477c8af2a2fc`）。

NyaTerm v2.1.7 的[参考仓](https://github.com/nyakang/zmodem2)审查范围为
`2728ac6a1f571c5eded016f81decd780e6188589..54ab0fb6451b0afca0af216267dce3c3ccf0ff97`。
ZzClawTerm 现有个人仓引用也锁在这个终点。组织基线比原 0.7.3 基线多 47 条提交，
包含 lrzsz2 的历史。保留新版状态机、内联缓冲区、可替换 CRC 实现与独立命令行工具。

## 接入主程序

**下载不能只改 Git 引用。** 0.8.0 默认收到 `ZFIN` 后等待并消费最终的 `OO`。
终端运行时已有独立的收尾逻辑，需要一起处理同一批输入中的目录变更事件和提示符。
在传输层的 `accept_download` 里，两种流控方式创建接收器后、首次输入前调用：

```rust
receiver.set_external_finish(true);
```

启用后，库在对端 `ZFIN` 校验码处停止读取。调用方照常处理 `WriteWire`，写完回复并
调用 `wire_written` 后得到 `SessionCompleted`。按 `submit_wire` 实际消费的长度
把剩余数据交给终端收尾逻辑，不能丢弃整个输入块。普通协议客户端保持默认模式。

上传时收到 `FileCompleted` 还要检查 `sender.last_file_skipped()`。
对端发 `ZSKIP` 也会完成当前文件；应继续处理下一文件，但不要将跳过计入成功数。
主程序切换依赖时需单独验证这一统计及真实 PTY 的延迟收尾，本轮未修改主程序。

## 补丁对照

| 参考提交 | 本仓提交 | 处理方式 |
| --- | --- | --- |
| `4854d746` | `9a8ae27` | 缺少可选 rz/sz 时静默构建，保留 Unix 探测和环境变量变化跟踪。 |
| `8b65cb5c` | `789a092` | 独立 GitHub 工作流验证产品分支；保留上游 Woodpecker。 |
| `f546f8f6` | 本文 | 按组织仓基线与接入方式重写说明。 |
| `6db3668f` | `b8a467a`、`352b5e4` | 会话保留 ESCCTL，按协商选择 CRC16/32，覆盖元数据、数据、头和校验码。验证重传、分片取消、跨文件协商和跳过。 |
| `7b8518d6` | 跳过 | 旧基线的变基记录已过期。 |
| `87a80216` | 本文 | 使用本轮真实互通结果。 |
| `54ab0fb6` | `464e1da` | 仅优化软件 CRC，保留自定义实现与无默认特性构建。 |
| 0.8.0 联调 | `69bc171` | 增加按接收器启用的终端收尾模式。 |

## 验证与同步

Linux x86_64，Rust 1.100.0。提供 lrzsz、socat、shellcheck、mandoc，执行：

```sh
make ci
cargo build --locked -p zmodem2 --lib --no-default-features
cargo build --locked -p zmodem2 --lib --target x86_64-pc-windows-gnu --target x86_64-apple-darwin
cargo check --locked -p zmodem2 --all-targets --target x86_64-pc-windows-gnu --target x86_64-apple-darwin
```

- 工作区构建、格式、严格 Clippy、文档均通过。库测试默认和无默认特性各 48 项，
  文档示例各 2 项；lrzsz2 集成测试 1 项，真实 rz/sz 双向批量、取消、时间与权限共 6 项通过。
  缺工具时单独执行 Cargo 测试会跳过这 6 项，应核对实际运行数量。
- Windows GNU 和 macOS 仅交叉构建及检查通过；原生运行待验证。
- NyaTerm v2.1.7 临时副本（Rust 1.100.1）通过本地路径引用本仓。原 0.7.3 的
  两项真实 PTY 测试通过，仅换 0.8.0 后两项均在目录变更事件断言处失败。
  按上述方式开启终端收尾后，`cargo build -p nyaterm-transport` 和
  `cargo test -p nyaterm-transport --lib -- zmodem --nocapture` 通过（66 项），
  包括真实双向传输、即时及延迟 400 毫秒的结束回复、50 MiB 本地会话下载。

下次同步先核对 Codeberg 提交和标签，快进 `main`。记录旧基线与产品分支尖端，
在 `zzclawterm` 上逐项变基，删除上游已覆盖的功能，用
`git range-diff 旧基线..旧尖端 main..zzclawterm` 复核。重点确认结束序列归属、
CRC 协商、控制字符转义和跳过语义，复跑上述检查并更新本表。
主程序接入时使用组织仓完整提交 SHA 并同步锁文件。
