# hyper-lsp-core

Hyper LSP 的共享 Rust 库。MIT，0.1.4 [发布与校验](docs/release.md)。[H1 草案](docs/contract.md)和[夹具](docs/fixtures.json)保持原样。当前可在内存中验证定义查询，CLI 使用同一组虚拟文件。真实语言解析、项目权限和跨语言聚合分别由语言仓与宿主提供。

## 会话失效与版本锁定

共享会话解绑、撤权或绑定清单过期时，句柄可返回 `u64::MAX`。该值表示没有有效快照。即使刚创建的请求也带此值，H1 交付和 `editor.v1` 仍返回 `Stale`，协商后的 `hyper/routes` 返回 `-32801`。请丢弃旧页和游标，在重新获授权后用新句柄发起查询。同名会话不能恢复旧句柄。自定义宿主请勿把该值用作有效版本。

Java、Web、Rust 与宿主应在集成时统一锁定同一个 Core Git 提交，并在最终依赖树核对来源。此修复无需修改 H1 字段、Provider 签名、语言事实版本或清空缓存。Windows x64 可用 `cargo test --offline --locked --all-features -j1 --test editor --test h1 --test process retired_` 复测三个入口。

## 已保存文件的并行批写

Windows x64 启用 sqlite 后，可调用 `session.facts_batch_parallel(&views, &cancel, workers)`。沿用 `facts_batch` 对 1–32 个已保存且 URI 互异的 View 的校验，结果与输入同序。仅准备阶段可并行，写入仍复核权限、版本和取消状态，共用一次 FULL 事务。旧入口等同于传 1，传 0 返回 Invalid。线程数包含调用线程，实际不超过批内文件数。

每个额外线程启动前向共享 Budget 预留 2 MiB 栈，直到 join 后归还。余量不足时减少线程，必要时串行。只有遇到预算拒绝且没有其他错误时，归还栈后才释放首个失败行及其后续各行的临时结果，按输入顺序串行重试这段一次。提取回调应可重试、响应取消、不递归等待；并行准备期间嵌套批写返回 Conflict。预算统计包含显式租约，整进程内存需单独测量。可运行 `cargo test --offline --locked --all-features -j1 --test persisted_facts parallel_batch -- --nocapture`。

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

### 标准 stdio 输入

两个 stdio 入口共用字节流读取器。帧头保留 8 KiB 上限，只接受单个十进制 Content-Length。正文按实际收到的字节解析，必须恰好包含一个 JSON 值并消耗声明的全部字节，不按声明长度分配整块缓冲。正文不写临时文件。截断、重复长度、非法 JSON 或资源错误会终止连接，取消在途请求并释放会话。

1 MiB 用于判断消息排队成本，不是正文大小上限。按实际字节、字符串外的数组和对象结构估算解码开销。Windows 在大消息解码期间检查物理内存、可提交内存和地址空间余量。该估算不是分配器硬上限，也不代表 Desktop 进程树内存。完整 JSON 值、已打开的文档及 Provider 的工作空间仍会占用内存。

最多一份大消息排队等待工作线程取走，正在执行的消息单独计。普通取消消息不需要大消息许可。连续大帧触发背压或原有 16 项队列已满时，顺序字节流中排在后面的取消通知和断连可能延迟。用 `cargo test --offline --locked --features cli --test stdio_input` 验证。

### 标准 LSP 多页响应

标准 stdio 逐页读取 H1，单页仍为 1–200 项。无需客户端提供部分结果令牌。标准位置和符号数组仅返回 Exact 项，按原顺序合成一个带字节长度的响应。Hover 仍只返回唯一 Exact 项。实验扩展和嵌入式 H1 保持原有分页语义。

适配器使用 64 KiB 编码缓冲。数组超过缓冲时仅暂存标准位置或符号 JSON，不暂存源文件、详情和请求正文。Windows 在宿主的可信用户临时目录独占新建文件，写入前设置受保护的空 DACL，关闭即删除。磁盘开销随编码结果增大。此缓冲不包括语言提取、单个 H1 页、单条记录、游标或客户端资源。请确保临时目录安全可写并有足够空间。

发出帧头前遇到取消、版本失效、查询错误、循环游标或暂存失败会丢弃整份结果并返回错误。发帧后必须完成该帧，传输失败会中止连接。Provider 必须按稳定快照推进游标并响应取消。测试命令为 `cargo test --offline --locked --features cli --test stdio_pages`。

## 嵌入

0.1.4 新增 [Session::facts_batch 有界事务批写](docs/shared-facts.md)。0.1.3 新增 [Runtime::release_saved 分批释放已保存源码](docs/shared-facts.md)。0.1.2 改进[跨工作区回收及全局磁盘清点](docs/resource-candidate.md)。

[共享会话](docs/shared-facts.md)默认仅使用内存。Windows x64 的可选 sqlite 功能支持[按需持久化及重启复用](docs/persisted-facts.md)。集成多个语言库时，统一把下例 tag 换成 GitHub Release 的 manifest.json 中 sdk_pin 对应的 rev，不要混用两种 Git 依赖来源。

Java、Web、Rust 和 Desktop 可在同一依赖图中锁定下列代码提交。默认功能不启动后台线程。详见[交接回执](docs/README.md#7-core-运行时交接回执)。

```toml
[dependencies]
hyper-lsp-core = { git = "https://github.com/Hok1/hyper-lsp-core", tag = "v0.1.4", default-features = false }
```

- [最小调用](examples/minimal_host.rs)使用 [LanguageProvider](src/lib.rs) 的同步 query。每次游标请求回调一次，终态与本页一起返回。使用 collect 在交付前复核身份、版本和取消。下一页更换 requestId，保留其余查询字段。只有首页唯一完整 exact 命中可通过 Page::direct 直达。
- [HostServices](src/host.rs) 由宿主按真实根、Worktree 和配置隔离。MemoryHost 只接受宿主提供的虚拟快照，根 URI 以 / 结尾，基础文档版本为 1。Edit 仅修改会话，版本后退或同版本不同内容拒绝整批。回滚用新版本提交旧文本。Saved 更新基础内容，Close 或 release 撤销覆盖。文件批次只推进一次 revision。订阅断开后需重新订阅并校准。with_dependencies 只接受宿主预先授权的只读快照。
- [队列与合批](src/scheduler.rs)交给宿主单个工作线程驱动，优先当前跳转。被抢占任务需检查令牌并由宿主按需重排。监听源仅由宿主提供，300 ms 静默或 1 秒上限后刷新，溢出时重新校准。
- 可选 sqlite 提供 [Index](src/index.rs)。为每个工作区分配独立应用数据目录。replace 原子替换整文件事实，空列表删除。读取通过 snapshot。独占启动时才可调用 recover，返回 true 需重建。未知版本拒绝打开。禁止传入源码目录。
- 可选 parser 提供 [Tree-sitter 回调](src/parser.rs)。语言仓注入兼容语法，逐文件限制输入和解析时间，语法错误返回不完整标记。提取回调需自行控制耗时。cli 启用[进程适配](src/protocol.rs)。默认库不启动线程或加载 SQLite、语法包。
- 其他仓可在独立的 W1 测试句柄上调用 [conformance::check_definition](src/conformance.rs)，校验共享 Java 夹具。其余语言可用 fixture_host 的宿主、collect 和自有预期集，不应声明 Java 能力。

## 宿主接入

|能力|入口与约束|
|---|---|
|文件系统|可选 `disk` 的 ReadRoot 由宿主指定已授权目录。read 仅接受范围内相对路径和显式字节上限。scan 受条目数和取消令牌限制，Inventory::changes 比较大小与修改时间，作为监听丢失后的校准提示。首次加载和跳转前仍要核实内容。|
|索引|可选 `sqlite` 的 MemoryHost::indexed 绑定独立的 Index。通过 HostServices::submit 交付整文件事实，保存、改名、删除和 rescan 在提交成功后发布 revision。Edge.target 可使用目标文件 URI 触发传递失效。符号 ID 关系需要语言仓另提交对应文件依赖。|
|符号|ReadSnapshot::symbols 提供分页召回。MemoryHost::workspace_symbols 会从当前会话结果中隐藏存在未保存更改的文件，语言仓合并覆盖后再判断是否完整。订阅事件和回收见 [host 测试](tests/host.rs)。|
|调度|通过 Worker::new 显式创建单个工作线程，所有语言共享预算。任务响应 Cancellation，take_rescan 返回积压或抢占标记。HotCache::insert_with 先预留再构建，reclaim 清掉缓存持有的引用。Budget 的 in_use、peak、denials 只计租约。|
|磁盘空间|Desktop 使用 `Runtime::open_managed(scope, root, budget, dir, min_free_bytes)`。末项为所在卷保留空间，按实际需要增长，无固定项目额度。宿主在后台调用 `index::trim_idle_caches(&registered, GLOBAL_BYTES)`，默认 1 GB 仅为闲置回收目标，返回剩余字节。仅传应用登记的专用缓存目录。|
|标准客户端|可选 `cli` 的 [protocol::serve](src/protocol.rs) 按 describe 声明能力，映射七个标准操作。hover 使用 detail 纯文本，缺失时使用 name。实验性 hyper/candidates 需双端协商，serve_with_routes 可额外注入静态路由查询。结果由 Desktop 聚合。|
|终端客户端|[cli::run_with_index](src/cli.rs) 接受已授权的根、已绑定句柄和宿主索引函数。Core 自带二进制只演示夹具，不解释实际工程。|

## 验证

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --offline --all-targets --all-features -- -D warnings
cargo test --workspace --locked --offline --no-default-features
cargo test --workspace --locked --offline --all-features
cargo build --release --locked --offline --all-features --bins --examples
cargo run --release --locked --offline --all-features --example measure
cargo run --release --locked --offline --all-features --example pipeline
```

Windows 在上述构建后执行 `./examples/measure.ps1` 和 `./examples/private.ps1` 可分别采集三轮夹具及磁盘基准数据。查看[第三方依赖声明](THIRD_PARTY.md)。[验收口径](docs/acceptance.md)与[当前缺口](docs/README.md)见交接文档。尚未发布 crate。

### Windows 共享索引驻留采样

在已执行 `cargo fetch --locked` 的 Windows x64 环境运行 `./examples/private.ps1 -Shared > shared-residency.jsonl`。CI 的 `shared-residency-windows` 保存同一命令的三轮原始数据。每轮单独启动一个 Release 测试进程，按 256 个来源、每事务最多 32 行处理 10,274 个合成文件。断言冷建、重开、单改分别提取 10,274、0、1 次，逐字节检查输出与关闭后的租约归还。

`samplesMsBytes` 记录启动后毫秒数和该进程的 Private Working Set 字节数，约每 25 ms 采样，可能漏掉短峰。`results` 包含各阶段时间、事务数、租约峰值和磁盘采样。三类合成数据使用同一个流式编码器，包含测试框架与夹具开销，未加载实际语言分析器、Desktop 或 WebView2。请单独验收 Desktop 进程树的匹配基线增量。

同一进程接着让三个分析回调同时申请并实际填充 1、2、3 MB 缓冲区，保持 250 ms 后分别验证单路取消、整组撤权，最后保留 250 ms 观察窗口。测试内时间从测试函数开始计算，外部采样从进程启动后计算，两者有启动偏差。观察窗口只用于短时采样，不代表长期闲置或无泄漏证明。
