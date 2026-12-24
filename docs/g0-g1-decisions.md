# Core 协调回执 · G0 冻结与 Desktop G1 决策清单

**建议立即准备 Desktop + Java 的隔离联调。正式 G1 等四方同 SHA 的 CI 回执和 G0 确认。** 当前没有必须先改 H1 字段才能开展的 Java 导航任务。开启自动直达前必须验证会话文件可见性和最终交付时的过期拒绝。两个缺口已在锁定代码上复现。仅凭现有 MemoryHost 和 Delivery 不能证明这两点。

本文件是协调建议，不宣布冻结。唯一共同依赖为 Core 0.1.0 `c3364269ae39f4f2d31e91491e23af947de7364d`，三个语言仓默认关闭 Core features。沿用 [H1](contract.md)、[样例](fixtures.json)、[阶段顺序](README.md#4-并行顺序与交接)和[验收门禁](acceptance.md)。本地 `740f21c` 只加了[单次覆盖测试](query-coverage.md)，无需修改消费者依赖。

## 证据与范围

|来源及受测版本|已报告的入口和数据|仍不能证明的事项|
|---|---|---|
|Java `docs/core-handoff.md`，`d89f454960de94c69fd1c48e1b93d4397b2b1a16`|MemoryHost + JavaProvider 与独立入口的 47 题一致，定义 27/27。mall 峰值 19.317 MB，每轮预留 32 MB。|实际授予 20 MB 是否足够、并发交付安全、Desktop 整树增量。|
|Web `docs/README.md` 的 Web G0 回执，`697eb3be725f121a35153d58f9e6ca8a61e16690`|独立 persistent CLI 万短文件首次 11.44–14.90 s，CLI 峰值 18.57 MB，stdio 峰值 19.59 MB。嵌入内存保存到定义 P95 23.37–44.31 ms。|CLI 单文件变更后全量校准有一轮 520.16 ms 超过 500 ms。独立进程的持久读取能力不能推到嵌入端。|
|Rust `docs/direct-validation.md`，代码 `8f48339d7bb95ebdf501963e8fd17ed35435387f`|AAW 191 题中 190 次直达、0 错跳、1 个 Windows cfg 候选。已区分局部定义与全局缺损。|可信目标配置未统一。样本偏唯一名称，独立进程 USS 与嵌入内存不可混算。|

上述数字来自语言仓回执，本轮未重跑。现有材料不能替代 Desktop、Java、Web、Rust 四方各自 CI 的同版证据。不要相加不同进程、不同采样时刻的峰值。

## 必需决策

分类中，“适配”表示使用现有公开接口。“可选扩展”表示新增宿主能力应先评审，旧实现有保守回退。“契约调整”指若要提供该项统一保证，必须先约定新的公共语义或类型。每项最后一栏列出现有测试和仍需补测的行为，后者不计作通过。

|阶段与事项|最小反例和影响|判定、责任与准入条件|复用或追加验收|
|---|---|---|---|
|G0 依赖、能力与版本|Java 引用 git rev，Desktop 又按 path 引入同版本，类型或 SQLite 链接可能重复。影响四方。|**适配**。Desktop 收集每方提交、Core 来源、锁文件、features、命令和结果。确认单份 Core、至多一份 SQLite 原生实现。仅声明实际支持的操作，缺失能力返回 unsupported。四方确认前只做预联调。|各仓运行 `cargo tree --locked --offline -i hyper-lsp-core`、`cargo tree --locked --offline -d` 和各自 CI。Desktop 再检查最终依赖图。|
|G0 工作区身份、配置和附加|同目录名的两个 Worktree 共用缓存，或给只接受 null 的 Java attach 强塞统一根对象。影响全部 Provider。|**适配**。Desktop 授权并规范化真实根、Worktree、环境和根 URI，生成隔离身份。每根每配置构造受限宿主。Web 保持构造期只读配置，Java 保持 null，Rust 走其已有配置。workspaceId 不能授予权限。Handle 私有状态继续用受限包装器。无需新增 Handle 字段。|host 的 scoped_attach、dependency_grants、scoped_disk_reads。Desktop 补测同 URI 不同根、切换时在途结果、权限撤回。|
|G0 租约和释放|两个视图复用根，关闭一个清空另一个草稿，或同一索引重复预留。|**适配**。Desktop 管总额，Core reserve，语言仓按共享实例复用缓存。区分关闭文档、最后一个会话使用者 release(Some)、单次工作区 detach 和最终资源释放。额度冲突不能静默扩容，先拒绝或协调重附加。|host 的 leases_are_shared、releasing_one_attachment，runtime 的 desktop_can_observe。补测双视图共享同会话、最后退出、取消回收和拒绝后降级。|
|G0 结果语义|无关依赖缺失把所有定义降级，或漏掉竞争导入却返回唯一 exact。影响三语言和 UI。|**适配**。Provider 证明单次覆盖，Desktop 使用 collect 和原版 Page::direct。真实缺损保留带原因的 partial，条件未知可保留 inferred 候选。全局枚举独立判断。取消、过期、分页和推断均不得绕过直达门禁。|query_coverage 全套，h1 的 overloads、reject_late_pages。各语言换成自己的已标注正反例。|
|G1 会话可见文件|S1 通过另一句柄新建未保存 B，A 引用 B。list 只见磁盘，可能漏掉 B 或误选同名旧目标。Java 已报告，Web/Rust 同样依赖枚举。|**适配先行**。Desktop 持有所有编辑来源的会话清单，向每个会话提供受限视图，或为同一 Provider 组补齐已有和后续 Edit/Close，不能把所有会话 URI 混进一个 list。不能保证完整时标为不完整，禁用受影响直达。**可选扩展**见下表。|下方探针。G1 补测先打开 B 再 attach、另一句柄编辑、S2 不可见、关闭 B 后恢复、删除时草稿仍在。|
|G1 交付竞态|请求 A 不变，目标 B、别名文件 C 或 cfg 在计算后变化。磁盘 revision 相同，旧页仍可直达。影响全部查询与游标。|**适配先行**。Desktop 统一串行登记所有编辑、关闭、根和配置切换，发起时记录本地会话代次。在同一提交序列中比较代次、当前根和请求身份再更新 UI，变化即丢页、清游标并重查。不得仅在查询线程末尾检查。若存在绕过宿主的写入源且无法封闭竞态，阻塞该路径直达。|下方探针、Java tests/core_host.rs。补测读完到 UI 提交间编辑目标、同版本重开、依赖变化和空结果变有结果。|
|G1 单一事件源与失效|仅收到监听 ID 或 Applied，无法知道重命名两端。错把覆盖保存为基础内容会污染其他会话。|**适配**。Desktop 保留路径后合批，传入已有 Change 批次，保存只认宿主确认的基础内容。订阅断开、溢出或不确定时重列举和校准，期间不宣称完整。禁用第二套监听。|runtime 的 repeated_events、host 的 overlays_survive、[消费探针](probes/consumer.rs)。补测 Desktop 实际 watcher 丢失与恢复。|
|G1 验收|独立 mall 峰值小于 20 MB 仍可能在多个根叠加超过总额。|**适配**。可先单语言内存路径。Desktop 完成真实输入、候选、跳转、返回，覆盖未保存、取消、跨根、关闭和失效。用同构建关闭功能基线测整树私有工作集三轮，新增峰值 ≤100 MB。未测不得宣布 G1 通过。|复用 Java 47 题及 Worktree 题，记录错误候选、漏跳和旧页回写。按 acceptance.md 保存逐时点数据，单列驱动。|

## 可并行或后续决策

|需求与最小反例|分类与安全回退|阶段、影响及复用测试|
|---|---|---|
|会话枚举、快照代次、原子批读。list 后批量编辑，读到旧 A 和新 B。|**可选扩展**。优先评审会话限定的不可变视图，统一列举、批读和交付复核。或在全部操作前后校验同一单调代次，绑定宿主实例、根、配置、会话、磁盘和覆盖。关闭、重开、释放均失效。旧宿主重读并结合 G1 串行交付，冲突有界重试或 stale。循环 read 不能声称原子。|三语言共用。新接口不阻塞具备上述保护的 G1。复用探针并补批次中途变更、ABA、旧游标拒绝。|
|Rust target triple、实际 cfg、features、包与测试目标。Windows 服务分析 Linux 测试目标，两个条件定义相反。|**适配**。Desktop 只传可信且带来源的只读配置，由 Rust 求值。未知不等于空配置，不执行工程命令。变更重绑工作区、撤销旧查询并使语义缓存和游标失效。不能确认时保留候选。|不阻塞 Java G1。Rust 复用 191 题，另加同一源码切换目标、feature、测试开关。不能以消灭第 191 个候选为验收条件。|
|动态 CPU 和 I/O 配额。三语言各自认为可再开一个线程，字节预算均成功。|**可选扩展**。共享可取消的并发许可需要宿主协调，释放要覆盖错误和取消。当前由 Core 单工作线程和宿主串行调度。Web 独立模式的读取线程上限不能搬到嵌入端。|不阻塞 Java G1。复用 runtime 的 worker_preempts、bounded_priority、hot_cache。追加三语言同一时点许可总数检查。|
|Web 按路径订阅。Applied 只有 revision 和 pending，接收方无法识别删除或覆盖变化。|**可选扩展**。已有路径的入口按 G1 处理。若消费者只能订阅，另评审有序路径批次、会话范围、前后代次和断档重扫。不要改已有 Applied 字段或假设每次 Edit 都发事件。|增量提速可后置。无法感知失效时必须先禁用结果复用。复用 consumer 探针，补乱序、重复、超限断档。|
|Web 持久索引读取。HostServices 有 submit，没有限定范围的读快照。独立进程能读 Index，嵌入端无法据此读取宿主库。|**可选扩展**。G1 先用内存。后续由 Core 提供工作区、Provider、格式、revision 受限的逻辑读视图和有界分页。旧宿主返回不可用并回退。会话草稿不落库。禁止语言仓自行打开共享数据库。|Web、Java、Rust 热启动优化。复用 index 的 atomic_replace、indexed_host、bound_queries、cache_pressure。补测未知扩展版本与越权读取。|
|完整路由集合。Java 返回 Vec<Route>，普通 query 不支持 routes。|**适配**。G0 明确能力边界。Java/Web 通过现有独立入口提供完整稳定集合，Desktop 按授权根和有效快照聚合。stdio 仅在协商后用 serve_with_routes，回调给全量，由 Core 切页一次。不得把 Route 伪装成 Item。|不阻塞 Java 定义 G1。G2 前验证同路径不同方法、跨根、未知条件、51 条与 201 条，复用 process 的 routes_adapter、h1 的 route_facts。|
|部分或已分页路由。Web 已截断为 50/51 并标 partial，转成 Vec 后丢原因，再切页可能误报完整。|**契约调整**仅在要求统一、无损的类型化路由分页时需要。现有 Rust 回调无法表达上游 status、reason、complete、nextCursor。先保留语言适配层的部分语义，不能保真时不协商该扩展。优先评审并列的可选路由页入口，复用 H1 现有状态和字段，不改 Page.items 或旧回调。|不阻塞 Java G1。若冻结范围包含统一部分路由，此项阻塞该能力冻结，G2 启用前必决。补测 partial 有无后页、游标过期、同页稳定顺序及取消。|
|悬停与分页。两个 exact 或一项 partial 不能无损地转换为一个标准悬停。|**适配**。H1 内以 Item.detail 明文和 range 表示，保留 Page 的状态、原因与游标。标准 stdio 只返回汇总后的唯一 exact，缺 detail 会回退 name，不能表达 partial。语言仓应给真实明文。需完整性提示的 UI 读 H1，不能从标准响应反推完整。若未来要求新增结构化内容或修改标准响应，先另提契约评审。|不阻塞 G1 定义。复用 process 的 standard_clients、candidates_are_opt_in，追加跨页多目标、无明文、部分悬停与取消。|

## 锁定 SHA 的最小复现

在 Core 仓内 target 临时消费工程运行。依赖使用上方 git rev、default-features=false 和 serde_json 1，复制 [fixtures.json](fixtures.json) 到临时工程 src。以下断言记录当前缺口，不能作为修复后的预期。目标变化发生在 Provider 生成页后、最终交付前。新查询已经发现缺损，外层交付检查仍放行旧目标。

```rust
use hyper_lsp_core::*;
use std::sync::mpsc::TryRecvError;

fn edit(uri: &str, text: &str) -> Change {
    Change::Edit {
        session: "S1".into(),
        document: Document { uri: uri.into(), version: 2 },
        text: text.into(),
    }
}

fn main() {
    let (provider, h) = conformance::fixture_host();
    let rx = h.subscribe().unwrap();
    let new = "file:///fixture/New.java";
    h.apply(&[edit(new, "class New {}")]).unwrap();
    assert!(h.read("S1", new).is_ok() && h.read("S2", new).is_err());
    assert!(!h.list().iter().any(|u| u == new));
    let r: Request = serde_json::from_value(
        serde_json::from_str::<serde_json::Value>(
            include_str!("fixtures.json")
        ).unwrap()["request"].clone()
    ).unwrap();
    let c = Cancellation::default();
    let delivery = Delivery::begin(&h, &r, &c);
    let page = collect(&provider, &h, &r, &c);
    let target = &page.direct(&r).unwrap().uri;
    h.apply(&[edit(target, "interface Api {}")]).unwrap();
    assert_eq!(h.revision(), 7);
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    assert!(delivery.finish(page).direct(&r).is_some());
    let mut fresh = r;
    fresh.request_id = "r2".into();
    assert_eq!(collect(&provider, &h, &fresh, &c).status, Status::Partial);
}
```

本轮 Windows 本地执行 `cargo generate-lockfile --offline` 后 `cargo run --locked --offline`，上述现象均复现。在 Core 本地 `740f21c` 上核对 src、Cargo.toml、Cargo.lock、H1 与夹具和共同 SHA 无差异。以下命令通过 45 项集成测试，其中 query_coverage 6 项来自本地测试增量，其他 39 项来自共同基线。

```sh
cargo test --locked --offline --all-features --test query_coverage --test host --test index --test process --test runtime --test h1 -q
```

## 迁移顺序与签收

1. Core 和三语言确认上表适配边界、功能矩阵和降级语义。Desktop 汇总四方 CI、依赖图与版本，确认 G0 范围。未确认的统一路由页保持未冻结。
2. Desktop 先完成授权、租约、编辑入口和提交序列保护，再接 Java。两项探针在宿主层应变为“正确可见”和“旧页拒绝”。跑真实导航、回退、隔离与整树资源门禁。失败保留基础搜索。
3. Core 和 Desktop 先对可选扩展提交反例与兼容方案，再独立验证旧宿主回退，Java/Web/Rust 逐一按能力启用。迁移时新旧路径分别验证，不用新类型覆盖旧类型。
4. G2 前协调无损路由页，先补兼容读取和负例，再迁移生产者及 Desktop。若必须破坏兼容，先共同批准、升级不兼容版本并保留可回滚的旧组合。此回执不批准任何接口变更。
