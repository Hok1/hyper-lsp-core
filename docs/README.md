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
|嵌入式 H1 操作|Core 提供 SDK，语言仓提供 Provider|Desktop 通过宿主接入并管理预算|

依赖方向固定为 Desktop → 语言库与 Core，语言库 → Core。公共核心可单独编译和测试。禁止反向引用 Desktop、语言仓互相依赖、复制公共类型长期分叉或跨仓共享可写 node_modules、target 和数据库。

## 4. 并行顺序与交接

1. **今天即可并行。** Core 实现下页接口；Desktop 读 fixtures.json 模拟结果；各语言独立做解析器和本语言夹具，先返回本地数据。接口尚未冻结期间将适配集中在一个文件，不发布临时协议。
2. **G0 接口冻结。** Core 提交精确 SHA、crate 版本、H1 样例、最小调用程序和测试命令。其余四方在各自 CI 编译同一提交并报告结果。可并行开发的工作不等待 G0，正式集成等待 G0。
3. **G1 Java 纵向联调。** Core + Java + Desktop 跑通真实项目从输入搜索到跳转返回，再测 100 MB。Web、Rust 并行输出库和宿主 的一致性证据。
4. **G2 第二语言与跨语言。** Java、Web 各自导出样例，Desktop 按工作区合并匹配。对相同 URL 的不同方法、不同根、动态路径做负例。Rust 接入同一套资源调度。
5. **G3 发布候选。** 宿主锁定所有提交，复跑真实原生压力、安装包、离线与 UI 门禁。未达标的能力不宣称就绪。先发 Core，再各语言，最后 AAW 锁定通过验证的版本。

**冲突处理。** 公共接口变更先向 Core 提出，附最小失败样例、影响仓、兼容策略及迁移顺序。Core 先增加兼容读取和测试，消费者迁移后再移除旧接口。新字段默认可选；未知能力按不支持处理。首个稳定版前的破坏性变化也必须升级不兼容版本并明确迁移。未经共同确认不放宽内存、精度或范围限制。

## 5. 每位 Agent 的交付回执

每次交接复制下面的模板。Desktop 维护本次联调实际版本矩阵，不能只写“最新版本”。

~~~text
仓库 / branch / commit SHA / crate 版本 / H1 版本
依赖 Core SHA / Cargo.lock 状态 / 已启用 features
已支持能力、已知缺口、降级行为
单测、契约、宿主、离线测试命令与结果
测试工程 SHA / 平台 / 冷热索引耗时 / P95 / 峰值 MB / 产物字节
供其他 Agent 复用的夹具路径、请求与期望输出
依赖或阻塞项 / 需要谁做什么 / 变更是否兼容
~~~

本次划分沿用已确认的产品范围。H1 字段、命令拼写、实现顺序与夹具是建议的首版协作约定，由 Core 在 G0 完成编译验证。

## 6. Core 首轮交接回执

以下第 6、7 节是历史实测。独立进程已移除，当前验证入口见[仓库说明](../README.md)。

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

## 7. Core 运行时交接回执

推荐 Java、Web、Rust、Desktop 使用 [Hok1/hyper-lsp-core 的完整代码提交](https://github.com/Hok1/hyper-lsp-core/commit/c3364269ae39f4f2d31e91491e23af947de7364d)。分支 main，crate 0.1.0，H1 草案，无其他仓依赖。已推送，未发布。第 6 节是首轮历史记录，本节取代其接入说明与待办。四方尚需各自在真实依赖图中确认，再共同冻结。

```toml
[dependencies]
hyper-lsp-core = { git = "https://github.com/Hok1/hyper-lsp-core", rev = "c3364269ae39f4f2d31e91491e23af947de7364d", default-features = false }
```

[嵌入与功能选择](../README.md) · [变更与回滚](../CHANGELOG.md) · [依赖声明](../THIRD_PARTY.md) · [事件和取消](../tests/runtime.rs) · [隔离与索引](../tests/index.rs)。Cargo.lock 已提交，SHA-256 为 `C3FB2EDDF909174F2E2593DD93852AEA4CF138F43CC0023250E0BD714C39823A`。未修改 H1 文档、样例、已有 trait 签名或共享 JSON 字段。新增 disk、索引宿主绑定、按需启动的单工作线程、符号召回、缓存租约计数及标准协议适配。功能为累加启用。SQLite 由 Core 统一链接。

### 可复现验证

Windows 10.0.26300 x86_64 MSVC，Intel i5-12500H，Rust / Cargo 1.97.1，rustfmt 1.9.0，Clippy 0.1.97。先 fetch 锁定的依赖，再执行如下命令。PowerShell 中的配置循环两个分支均通过。最小配置 18 项集成测试，完整配置 39 项，其中 H1 8、宿主 7、索引 11、进程 7、调度及解析 6。无独立单元或文档测试。MSVC 生成导入库时打印链接信息，Clippy 未报错。

```powershell
cargo fetch --locked
cargo fmt --all -- --check
foreach ($flag in '--no-default-features','--all-features') {
    cargo clippy --workspace --locked --offline --all-targets $flag -- -D warnings
    cargo test --workspace --locked --offline $flag -q
    cargo build --release --offline --locked $flag
}
cargo build --release --offline --locked --all-features --examples
cargo run --offline --locked --example minimal_host -q
cargo doc --no-deps --offline --all-features --locked
./examples/measure.ps1
./examples/private.ps1
```

- [锁定代码的 CI](https://github.com/Hok1/hyper-lsp-core/actions/runs/51485875042) 对每个平台分别构建最小与完整功能，完整配置上传 JSONL 报告。远端排队、取消或未获取 runner 都不能计作通过。
- 独立消费工程使用上方 git rev 拉取，再执行 cargo run --release --locked --offline。将 [consumer.rs](probes/consumer.rs) 作为该工程的 src/main.rs 即可复现。三轮均验证 H1 定义、空结果、过期、取消，以及同路径两工作区、30 个未保存覆盖、1 万路径的 2 万次模拟重复变更和订阅溢出重订阅。提交耗时 16.082–17.563 ms，重校准 13.136–15.908 ms，末次 revision 72。[原始记录](consumer.jsonl)
- 从 git archive 导出 9ddad1f0f6ba7deb8c03dcae96c9c5867a91c475，在隔离目录构建旧版 SQLite 写入器。写入夹具中唯一 Api.run 符号后用新版打开同一缓存两次，每次保留 revision 1 和唯一正确目标。旧读快照、写锁冲突、取消、损坏恢复、拒绝更新格式、超额回滚及保留活动缓存另有集成测试。
- [fixtures.json](fixtures.json) 的定义预期为 Api.java 第 0 行 [21,24)。库与 CLI 逐字段比对，stdio 比对 URI 和区间。独立正例总数 1、正确 1、错跳 0、漏查 0。重复查询不增加独立样本。标准客户端只返回确定目标。重载、候选、缺失依赖和不完整索引另测，不计入语言准确率。

### 性能与边界

[磁盘基准](../examples/pipeline.rs)每轮独立生成 1 万个小型 JSON 文件，逐文件通过授权根读取并用 Tree-sitter 解析。每个文件一个合成符号，按 500 个文件一批提交 SQLite。新库计时含目录清单、读取、解析、写库和关闭，不包含生成工程，未清空 OS 页缓存。重开校准比较持久清单中的路径、大小和修改时间。另测逐文件全文复核。各组数值单位为毫秒，私有工作集为十进制 MB。

|轮次|千文件新库|万文件新库|万文件校准|万文件全文复核|保存一个文件|符号首批 P95|私有工作集峰值|
|---|---:|---:|---:|---:|---:|---:|---:|
|1|193.965|2213.396|78.696|1220.230|13.817|2.983|4.096|
|2|212.987|1684.618|79.908|1422.040|16.558|2.550|4.112|
|3|320.274|1850.446|74.274|1331.156|14.952|3.373|4.071|

- [磁盘原始数据](pipeline.jsonl)含每次采样的相对毫秒和私有工作集字节。Windows 64 位 GetProcessMemoryInfo，采样等待 25 ms，三轮分别 361、368、367 次，最长观测间隔 78、61、83 ms。第 3 轮一次间隔超出 80 ms 建议。全程中位数 0.852、0.713、0.958 MB，含生成和清理，不能代表常态导航或退出残留。驱动进程包含 Core，没有正式语言进程或 Desktop 基线。
- 每轮 4 组符号查询各 5 次，验证首位精确命中和无结果。万文件 SQLite 主库 6,606,848 字节。[另测内存夹具](fixture-final.jsonl)每轮 1 万次定义查询，P95 为 2.5、4.6、2.8 微秒。此文件中的峰值是总工作集，不与私有工作集合并。Windows release CLI 未压缩 2,483,200 字节，最小示例 2,256,896 字节。CLI SHA-256 为 `9D7C067ADB8289AABAC33BA215C821AB3D8B4DE0962B68C74E8711F74A7768B7`。
- 合成负载满足千文件 3 秒、万文件 20 秒、无变化校准 1 秒、保存 500 ms 和符号首批 100 ms 的数值目标。全文复核每轮均超过 1 秒。时间戳和长度可能相同，清单只能安排任务，不能证明内容相同。真实项目、冷磁盘、安装包增量、真实工作树切换、各语言语义准确率、Desktop 总内存和退出残留仍需在对应仓验证。
- 外部依赖只允许显式授权的定义类读取。索引缺失、语法错误或未合并的本会话覆盖会使符号页返回 partial。传递失效依赖语言仓交付指向文件 URI 的关系。超额、锁冲突或取消不发布半份变更。主库页上限不包括 WAL、临时文件与隔离副本。全局回收由宿主对专用目录调用。取消和解析时限依赖协作检查，不能强制中断任意语言回调。
