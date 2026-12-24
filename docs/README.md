# Hyper LSP 并行协作手册

## 1. 协作仓库

- [Hok1/hyper-lsp-core](https://github.com/Hok1/hyper-lsp-core) · 共享运行时与协议
- [Hok1/hyper-java-lsp](https://github.com/Hok1/hyper-java-lsp) · Java 代码导航
- [Hok1/hyper-web-lsp](https://github.com/Hok1/hyper-web-lsp) · 前端代码导航
- [Hok1/hyper-rust-lsp](https://github.com/Hok1/hyper-rust-lsp) · Rust 代码导航
- [AAW Desktop](https://github.com/pi-ixel/Awesome-Agent-Workflow/tree/main/desktop) · 客户端集成与全局资源验收

## 2. 版本基线

H1 尚未冻结，开发可先使用 [契约](contract.md) 和 [示例](fixtures.json)。核心与三个语言仓独立版本，统一 MIT。

## 3. 哪些代码放在哪里

|职责|唯一决策者|协作边界|
|---|---|---|
|用户选择的项目、会话、Worktree、SSH、权限与 UI|Desktop|决定可访问范围，传入隔离上下文。外部依赖只允许显式导航读取|
|变更来源|宿主|AAW 复用 Rust 文件监听，独立模式由 Core 适配客户端通知或本地监听。每个根只启用一条磁盘事件流|
|文档版本、覆盖层、调度、缓存、查询取消、SQLite 迁移|Core|语言仓通过接口读写逻辑记录，不能直接写共享数据库。Desktop 不解释语言表|
|文件名、全文、操作、最近历史与混合排序|Desktop|复用现有搜索。Core 只提供符号召回、可复用评分、分页和取消|
|语法树、类型推断、工程和框架语义|对应语言仓|解析器、测试工程随语言仓交付。Core 不出现 Spring、Vue、Cargo 等业务规则|
|HTTP 双向导航|Desktop 汇合，Java/Web 分别生产|Java 输出定义，Web 输出调用。两者通过 H1 交换事实，不跨仓调用|
|资源上限|Desktop 决定全局额度，Core 执行调度|独立运行使用默认限额。多个库不能各自再分配 100 MB|
|标准 LSP、CLI 输出、错误映射|Core 提供适配，语言仓绑定入口|AAW 默认直接引用 Rust 库，外部 LSP 可选且不能绕过预算|

依赖方向固定为 Desktop → 语言库与 Core，语言库 → Core。公共核心可单独编译和测试。禁止反向引用 Desktop、语言仓互相依赖、复制公共类型长期分叉或跨仓共享可写 node_modules、target 和数据库。

## 4. 并行顺序与交接

1. **今天即可并行。** Core 实现下页接口；Desktop 读 fixtures.json 模拟结果；各语言独立做解析器和本语言夹具，先返回本地数据。接口尚未冻结期间将适配集中在一个文件，不发布临时协议。
2. **G0 接口冻结。** Core 提交精确 SHA、crate 版本、H1 样例、最小调用程序和测试命令。其余四方在各自 CI 编译同一提交并报告结果。可并行开发的工作不等待 G0，正式集成等待 G0。
3. **G1 Java 纵向联调。** Core + Java + Desktop 跑通真实项目从输入搜索到跳转返回，再测 100 MB。Web、Rust 并行输出库、stdio 和 CLI 的一致性证据。
4. **G2 第二语言与跨语言。** Java、Web 各自导出样例，Desktop 按工作区合并匹配。对相同 URL 的不同方法、不同根、动态路径做负例。Rust 接入同一套资源调度。
5. **G3 发布候选。** 宿主锁定所有提交，复跑真实原生压力、安装包、离线与 UI 门禁。未达标的能力不宣称就绪。先发 Core，再各语言，最后 AAW 锁定通过验证的版本。

**冲突处理。** 公共接口变更先向 Core 提出，附最小失败样例、影响仓、兼容策略及迁移顺序。Core 先增加兼容读取和测试，消费者迁移后再移除旧接口。新字段默认可选；未知能力按不支持处理。首个稳定版前的破坏性变化也必须升级不兼容版本并明确迁移。未经共同确认不放宽内存、精度或范围限制。

## 5. 每位 Agent 的交付回执

每次交接复制下面的模板。Desktop 维护本次联调实际版本矩阵，不能只写“最新版本”。

~~~text
仓库 / branch / commit SHA / crate 版本 / H1 版本
依赖 Core SHA / Cargo.lock 状态 / 已启用 features
已支持能力、已知缺口、降级行为
单测、契约、CLI、stdio、离线测试命令与结果
测试工程 SHA / 平台 / 冷热索引耗时 / P95 / 峰值 MB / 产物字节
供其他 Agent 复用的夹具路径、请求与期望输出
依赖或阻塞项 / 需要谁做什么 / 变更是否兼容
~~~

本次划分沿用已确认的产品范围。H1 字段、命令拼写、实现顺序与夹具是建议的首版协作约定，由 Core 在 G0 完成编译验证。

## 6. Core 首轮交接回执

Hok1/hyper-lsp-core · 本地 main · 代码 SHA `9ddad1f0f6ba7deb8c03dcae96c9c5867a91c475` · crate 0.1.0 · H1 草案。Cargo.lock 已提交。无语言仓或 Desktop 依赖。没有推送、发版或完成 G0 联合冻结。Java、Web、Rust 和 Desktop 可先按[本地路径](../README.md)验证。远端包含该提交后再使用以下锁定配置。

```toml
[dependencies]
hyper-lsp-core = { git = "https://github.com/Hok1/hyper-lsp-core", rev = "9ddad1f0f6ba7deb8c03dcae96c9c5867a91c475", default-features = false }
```

[API 变更](../CHANGELOG.md) · [HostServices](../src/host.rs) · [LanguageProvider](../src/lib.rs) · [取消与候选示例](../tests/h1.rs) · [事件、租约与隔离示例](../tests/host.rs) · [进程测试](../tests/process.rs)。

### 验证环境与证据

Windows x86_64-pc-windows-msvc，i5-12500H，rustc / cargo 1.97.1，Clippy 0.1.97，rustfmt 1.9.0。首次通过 Cargo 拉取依赖，后续锁定离线运行。执行 cargo fmt --all -- --check 通过。下列命令分别在 --no-default-features 和 --all-features 下通过，完整功能为 sqlite、parser、cli。

```sh
cargo clippy --workspace --locked --offline --all-targets --all-features -- -D warnings
cargo test --workspace --locked --offline --all-features -q
cargo build --release --offline --locked --all-features
cargo build --release --offline --locked --all-features --examples
cargo run --offline --locked --example minimal_host -q
```

最小配置 14 个集成测试，完整配置 20 个，独立单元测试与文档测试均为 0。完整构建有 MSVC 创建导入库的信息提示。夹具 [fixtures.json](fixtures.json) Git blob 8cabbd96c234f1f3a80a5fb2545552be0bfd9802。库和 CLI 逐字段比对 response，stdio 比对 URI 和范围。定义成功样本仅 1 个，预期 Api.java 的 run，0 行 [21,24)，命中 1，错跳和漏查各 0。另测推断重载、无结果、取消、过期、预算、部分结果、权限拒绝及未知操作。没有真实语言准确率结论。

### 资源数据

release 全功能构建后执行 `./examples/measure.ps1`。[三轮原始结果](measure.jsonl)来自[基准程序](../examples/measure.rs)。每轮 1 万次同一内存定义查询，SQLite 每条只有一个 File 事实。新库计时包含建库与单事务写入，重启计时包含重新打开及逐条读取，未测冷磁盘或真实解析。

|轮次|定义 P95 μs|千条新库 ms|万条新库 ms|万条重开全读 ms|万条中重写一条 ms|驱动峰值工作集 MB|
|---|---:|---:|---:|---:|---:|---:|
|1|4.8|15.102|34.424|41.936|2.554|12.026|
|2|4.8|12.159|29.289|40.601|2.662|12.042|
|3|2.7|9.814|23.606|33.772|1.771|11.997|

CLI 2,245,632 字节，示例 2,046,976 字节，均未压缩。驱动 PeakWorkingSet64 包含共享页，轮询等待 5 ms，分别读到 11、6、5 个样本，可能错过退出前变化。未扣基线，未测完整进程树 Private Working Set、常态、残留及安装包增量，不计入 Desktop 门禁。

### 降级与待办

- 内存宿主不打开真实项目路径，符号链接、真实 Worktree 和系统监听恢复未验证。仅注入显式依赖。事件丢失需宿主校准。队列验证 10 万次入队，抢占依赖任务配合。尚未提供完整常驻工作线程和全局缓存淘汰。
- SQLite 是独立逻辑存储。MemoryHost.submit 返回 Unavailable，宿主需绑定持久层。缺少跨文件反向失效、跨版本迁移实测、锁冲突注入及磁盘配额回收。损坏恢复隔离旧文件后需重新索引。Tree-sitter 输入和时间受限，未测全量 AST 内存上限。
- 进程只提供夹具定义查询。未支持的请求返回 unsupported 或协议错误。缺少其他操作的通用 LSP 映射、协商候选和真实工程 CLI。未运行 Linux、macOS、远端 CI、消费者编译及 G1–G3 联调。四方应在各自仓库回报同一 SHA 的验证结果后再决定冻结。
