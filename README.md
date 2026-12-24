# hyper-lsp-core

Hyper LSP 的共享 Rust 库。MIT，0.1.0 开发版。[H1 草案](docs/contract.md)和[夹具](docs/fixtures.json)保持原样。当前可在内存中验证定义查询，CLI 使用同一组虚拟文件。真实语言解析、项目权限和跨语言聚合分别由语言仓与宿主提供。

## 本地运行

使用 Rust stable（本次验证为 1.97.1）。首次构建需准备 Cargo.lock 指定的依赖，完整功能和测试还需 C 工具链。已有缓存可跳过 fetch。

```sh
cargo fetch --locked
cargo run --offline --locked --example minimal_host
cargo build --release --offline --locked --no-default-features
cargo run --offline --locked --features cli -- query --root file:///fixture/ --request docs/fixtures.json --json
cargo run --offline --locked --features cli -- index --root file:///fixture/ --json
cargo run --offline --locked --features cli -- --stdio
```

示例返回 W1/S1 的第 7 版中 Api.java 的 run，UTF-16 区间为第 0 行 [21,24)。query 接受 H1 请求文件或包含 request 的整份夹具。index 只报告夹具清单。进程不会加载指定工程或运行工程代码。stdio 使用 Content-Length 帧，支持初始化、全文档同步、定义、取消和停机。didSave 等待宿主提供已确认内容。标准客户端只接收 exact 位置。

## 嵌入

同一工作区本地调试可使用以下配置。共享构建请按[交接回执](docs/README.md)锁定代码提交。

```toml
[dependencies]
hyper-lsp-core = { path = "../hyper-lsp-core", default-features = false }
```

- [最小调用](examples/minimal_host.rs)使用 [LanguageProvider](src/lib.rs) 的同步 query。每次游标请求回调一次，终态与本页一起返回。使用 collect 在交付前复核身份、版本和取消。下一页更换 requestId，保留其余查询字段。只有首页唯一完整 exact 命中可通过 Page::direct 直达。
- [HostServices](src/host.rs) 由宿主按真实根、Worktree 和配置隔离。MemoryHost 只接受宿主提供的虚拟快照，根 URI 以 / 结尾，基础文档版本为 1。Edit 仅修改会话，版本后退或同版本不同内容拒绝整批。回滚用新版本提交旧文本。Saved 更新基础内容，Close 或 release 撤销覆盖。文件批次只推进一次 revision。订阅断开后需重新订阅并校准。with_dependencies 只接受宿主预先授权的只读快照。
- [队列与合批](src/scheduler.rs)交给宿主单个工作线程驱动，优先当前跳转。被抢占任务需检查令牌并由宿主按需重排。监听源仅由宿主提供，300 ms 静默或 1 秒上限后刷新，溢出时重新校准。
- 可选 sqlite 提供 [Index](src/index.rs)。为每个工作区分配独立应用数据目录。replace 原子替换整文件事实，空列表删除。读取通过 snapshot。独占启动时才可调用 recover，返回 true 需重建。未知版本拒绝打开。禁止传入源码目录。
- 可选 parser 提供 [Tree-sitter 回调](src/parser.rs)。语言仓注入兼容语法，逐文件限制输入和解析时间，语法错误返回不完整标记。提取回调需自行控制耗时。cli 启用[进程适配](src/protocol.rs)。默认库不启动线程或加载 SQLite、语法包。
- 其他仓可在独立的 W1 测试句柄上调用 [conformance::check_definition](src/conformance.rs)，校验共享 Java 夹具。其余语言可用 fixture_host 的宿主、collect 和自有预期集，不应声明 Java 能力。

## 验证

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --offline --all-targets --all-features -- -D warnings
cargo test --workspace --locked --offline --no-default-features
cargo test --workspace --locked --offline --all-features
cargo build --release --locked --offline --all-features --bins --examples
cargo run --release --locked --offline --all-features --example measure
```

Windows 在上述构建后执行 `./examples/measure.ps1` 可采集三轮数据。[验收口径](docs/acceptance.md)与[当前缺口](docs/README.md)见交接文档。尚未发布 crate。
