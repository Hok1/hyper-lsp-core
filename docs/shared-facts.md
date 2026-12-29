# Windows x64 文件事实共享 · 内存入口

基线为 dded0cb8，已发布 SDK ac5c76af 不含此模块。新增 [shared](../src/shared.rs) 默认可用，不依赖 sqlite、disk 或 parser。无新进程、持久索引、协议字段或 Cargo 依赖。0.1.1 包含该模块及[可选持久化](persisted-facts.md)。不要在一个依赖图中混用不同 Core 来源。

## 接入边界

- 授权拥有者为每个 workspace、Worktree、授权域和根的组合创建一次 Runtime。scope 是宿主给定的唯一不透明 workspace ID，root 是以斜杠结尾的规范 URI。运行时实例本身是隔离边界。同字符串重复 new 不会自动合并。不同授权范围必须分实例，禁止把可写 Runtime 交给非授权查询方。
- 用同一个 Arc<Budget> 创建各实例和既有 Worker。提取运行在调用线程，Core 合并同键在途工作，不新建线程池。外层工作任务若已持租约，要给提取保留余量，避免重复计入同一临时量。
- 每个 provider 注册一个活动 Analysis。version 表示提取器及编码版本，config 由语言侧绑定所有生效的配置、target 和 features。install 是替换操作，覆盖时淘汰该 provider 的所有旧分区。不要每次请求 install。同一 provider 同时需要多种语义上下文时，先共享上下文无关的文件事实，保留语言侧分上下文绑定。
- Runtime.apply 接收可信宿主提供的 Change 数组。Saved 只能使用确认后的基础内容。Edit、Close 只作用于已连接会话。编辑后保存不自动关闭覆盖。文件事件复用 MemoryHost 的校验和实际文本差量，按 URI 清除对应基础分区。同内容保存及 Rescan 未变项命中旧缓存。外部依赖变化用 invalidate(&analysis, &[受影响的消费者 URI])，只清除指定提供者的基础及覆盖结果。多个事件需跨调用同步时，调用者需在更新完成前暂停相关语义交付。
- Session 只接收受权来源，view 由 Core 核验 URI、配置、会话与覆盖来源。facts 在未命中时从相同来源读取再调用提取器，发布前复核源代次、取消、权限与会话令牌。会话间不能转移票据。没有任意上传字节的提交入口。单文件提取器是可信语言代码，必须仅使用提供的 URI、文本及不可变配置，禁止读取外部可变状态或递归调用运行时。语言自有编码需有界、可验证，不在缓存中复制完整源码或 AST。
- Session.handle 是只读 H1/Hosted 适配器。revision 由运行时维护，基础和配置变化推进所有会话，覆盖变化只推进当前会话。用同一个句柄读取请求 revision 和 Hosted generation。它不支持写入、旧式 submit、事件订阅或外部依赖读取。语言侧把错误映射为现有取消、过期、预算或不完整状态，不把缺失当作确定的无结果。最终交付仍须经 collect 或 Hosted 校验。
- release(Some(id))、release(None) 或释放最后一个 Session 和关联 Handle 可解除该连接。最后一个连接解除时清空事实。revoke 永久关闭整个授权域，清理基础输入、覆盖与注册器，拒绝在途提交。已交出的 Arc 在读者释放前仍持有数据和租约，无法远程抹除。提供者必须配合取消，等待者可独立退出。

## 版本与票据

- editor version 只在同一会话、同一 URI 的覆盖内比较。S1、S2 同为版本 2 可以保存不同草稿。Edit 或 Close 推进对应会话 revision 和覆盖代次，使该会话之前的 View 失效。关闭后重新取票即可复用基础结果。其他会话原票据不受影响。解除连接后旧票据返回 Denied。
- 重新 install P（包括只改 config 或编码 version）或 invalidate P 的消费者会推进所有活动会话的 revision。普通请求和 Hosted 页需要按新 revision 重新发起。P 被替换的槽位对应旧 View 返回 Stale。Q 的原 View 仍有效，新取 Q 票据也复用未淘汰的缓存。当前无单独卸载 provider 的接口。
- 文件真正删除时，所有 provider 对该 URI 的基础 View 均返回 Stale，未覆盖的会话再取票返回 Missing。未保存覆盖继续由各自会话管理。缓存压力下票据有效也可能需要重新提取。

## 最小调用

以下用单词长度示意 opaque 编码。可执行的普通与 Hosted 双入口样例在 [Consumer 测试](../tests/shared_facts.rs)。

~~~rust
use hyper_lsp_core::{shared::{Analysis, Runtime}, Budget, Cancellation, Change, Result};
use std::sync::Arc;

fn file_facts() -> Result<()> {
    let budget = Arc::new(Budget::new(4096));
    let rt = Runtime::new("W1/tree1/grant1", "file:///fixture/", budget)?;
    let spec = Analysis { provider: "p".into(), version: 1, config: "debug".into() };
    rt.install(spec.clone(), 512, |_, text, _| Ok(text.len().to_le_bytes().to_vec()))?;
    let uri = "file:///fixture/a";
    rt.apply(&[Change::Saved { uri: uri.into(), text: "base".into() }])?;
    let session = rt.session("a")?;
    let ticket = session.view(&spec, uri)?;
    let result = session.facts(&ticket, &Cancellation::default())?;
    assert_eq!(result.as_slice(), 4usize.to_le_bytes());
    Ok(())
}
~~~

## 从 7507a5b 迁移会话清单

语言适配器直接调用当前会话的 session.handle().list()。返回已授权基础 URI 和该会话独有的新草稿 URI，按 URI 排序去重。无需额外传入私有 URI。旧 MemoryHost::list() 仍只列基础文件。禁止把会话清单跨会话复用，或当作磁盘清单回写 Rescan。

对返回的每个 URI 用同一个 Session 的 view 和 facts 查询。清单在一次读锁内形成，跨调用不冻结快照。交付前复核会话 revision。连接释放或撤权后 list 返回空，不能据此声称查询完整无结果。保存将基础 URI 暴露给同域会话，各自未关闭的覆盖仍优先。删除基础文件不删除编辑中的草稿，最后关闭后该会话也不再列出它。活动覆盖拒绝版本倒退，Close 结束本次编辑生命周期，宿主仍需按序交付事件。

Windows 离线复核中，旧候选在 session_inventory_discovers_only_visible_drafts_and_tracks_their_lifecycle 首次枚举时漏掉 x.java。修复后全功能定向 51 项通过（共享 20、H1 8、host 7、Hosted 9、进程 7），无默认功能共享 20 项通过。格式及定向 Clippy 通过。本次未跑其他仓真实 Provider。

~~~powershell
cargo test --offline --locked -j1 --all-features --test shared_facts --test h1 --test host --test hosted --test process -- --test-threads=1
cargo test --offline --locked -j1 --no-default-features --test shared_facts -- --test-threads=1
~~~

## 7507a5b 验收回执

Windows x64，Cargo 1.97.1，既有缓存，串行离线。以下命令实际通过。全功能目标共 73 项，含共享事实 18 项；无默认功能复跑相同 18 项。Windows 链接器对 runtime 输出建库提示，测试退出码为 0。

~~~powershell
cargo fmt --all -- --check
cargo clippy --offline --locked -j1 --all-features --lib --test shared_facts -- -D warnings
cargo test --offline --locked -j1 --all-features --lib --test shared_facts --test host --test index --test runtime --test g3_delta --test h1 --test hosted --test process --test query_coverage -- --test-threads=1
cargo test --locked --offline -j1 --no-default-features --test shared_facts -- --test-threads=1
~~~

| 夹具观测 | 结果 |
|---|---|
| 同 URI，S1/S2 不同草稿均为版本 2，S3 无覆盖 | 基础及两份草稿共 3 次。交替、关闭 S1 并解除连接后仍为 3 次 |
| 同 URI，P 依次改配置、改编码版本、显式失效 | P 含首次共 4 次，Q 共 1 次。随后删除文件，两者基础票据均过期 |
| 同 URI 两提供者，A/P → B/Q → B/P | 提取共 2 次 |
| A/B 并发读基础，同时取消另一个等待者 | 提取 1 次，两个有效读者成功，等待者在首个提取结束前收到 Cancelled |
| A/B 交替、A 草稿、释放后同名重连 | 共 2 次，基础和草稿各 1 次 |
| H1 DocumentSymbol → Hosted structure | 提取 1 次，编辑后两个旧请求均 Stale |
| 未变保存、Rescan 仅新增无关文件 | 原文件累计 1 次 |
| 512 字节压力夹具 | 峰值显式租约 512 字节，固定读者阻止淘汰，释放后可重用，最终归零 |
| 在途保存、关闭或撤权，错配置、非法批次、超额输出 | 拒绝陈旧或未授权结果，失败不发布 |

每次提取预留声明的工作字节，完成后按 Vec 容量和 Facts 结构大小缩减。source_fingerprint 只作进程内观测，缓存有效性由文本精确比较和来源代次保障。预算不含基础文本、覆盖、槽和键元数据、分配器、第三方解析器实际内部用量。不要预载整仓文本。压力淘汰扫描当前实例，跨实例共享总额度而不互相清除。最后会话释放后基础输入随 Runtime 保留到撤权或销毁。尚未验证整机内存、吞吐、包增量和真实样本导航，未实现重启复用。

## 首批迁移建议（待各仓验证）

先选 Java 单文件声明提取，让 documentSymbol 与 Hosted structure 共享声明名、完整范围、选择范围及签名的同一份编码，保留原有类型解析和重载判断。Web 可先接独立脚本或组件的局部声明，跨文件别名和 HTTP 绑定继续由 Web 负责。Rust 先接单文件语法声明，保留 crate、mod、cfg 和宏上下文。不要仅凭文件事实升级为 exact。

各仓在真实 Provider 提取点计数，对照原入口跑两个会话、编辑关闭、保存改名、依赖与配置变化、错误和竞争样本。报告解析次数、正确直达分母、错跳、候选、Partial、延迟和 Windows 内存，禁止以降低召回达成零错跳。阶段二再验证版本化 SQLite 与重启零重分析。

## 分批释放已保存源码（v0.1.3）

v0.1.2 的 Close 仅关闭编辑覆盖，Deleted 表示真实删除，Rescan 表示完整清单。分批加载请用 Saved，保留同一个授权 Runtime。宿主提交并丢弃输入 Change 和源码 Arc 后，在分析前记录会话代次。

```rust
let revision = session.revision();
// 完成本批 facts 查询，消费结果，释放文本快照和分析中的引用。
let bytes = runtime.release_saved(&session, revision, &uris, &cancel)?;
```

uris 为 &[&str]。成功后宿主才可释放对应源码预留。返回值为移除的 UTF-8 字节，不能推断 RSS 或持久化成功。外部持有的 facts 租约随最后一个引用释放。其他会话的覆盖或持有文本会使整批 Conflict，取消、错授权、过期或缺失均不部分释放。冲突时保留占用项，过期时重新核实输入。成功释放使所有会话旧视图和分页失效。

释放后 list 仅包含仍驻留的文件和本会话覆盖。宿主保留授权清单，再次读取前重新确认实际内容并提交 Saved。SQLite 合法命中可免提取，用 cache_stats 核实。纯内存或未写入时需要重新分析。语言提供方需先消费每批结果，避免保留文本或把末批 list 当成完整工程。跨批语义缺上下文时保持 Partial。完整 Rescan 才可按清单清除不再存在的磁盘行，真实删除仍发送 Deleted。非驻留文件改名用旧 URI 的 Deleted 和新 URI 的 Saved。

Windows x64 定向复验

```powershell
cargo test --locked --no-default-features -j1 --test shared_facts
cargo test --locked --all-features -j1 --test shared_facts --test persisted_facts
```

## 已保存文件批写（v0.1.4）

Windows x64 启用 sqlite 后，使用 session.facts_batch(&views, &cancel) 按输入顺序取得结果。每组传入同一会话的 1 至 32 个不同已保存视图。新提取的事实在同一个 FULL 事务内提交，提交前重新验证整组。提取时不持有工作区锁。预留额度和 disk / 3 主库上限保持不变。新共享库使用 8 KiB 页，已有 4 KiB 库保持原页大小。若旧库空间不足，可在宿主受控的新授权缓存目录内重新确认源码并重建，遵守全局配额。

成功后消费结果并释放引用，再按需调用 release_saved。组间有独立的提交边界。遇到占用、取消、过期、草稿、仅内存命中或写入失败，不能把失败组计为完整。普通 facts 仍可在磁盘失败时返回内存结果，此时批写返回 Unavailable。恢复持久化后，释放并重新确认源码或显式失效后重试。全量交付前还需核对清单代次和覆盖范围。

### 在一次冷解析中生成候选键

启用 SQLite 后，已保存文件的前台按需提取和后台批次均由同一个弹性提取器交付两种输出。语言提供方从仍然存活的语义对象生成候选键，使用 `out.wants_candidate_keys()` 避免在草稿和纯内存分析时做额外工作。生成临时键时应计入解析工作租约，调用一次 `out.candidate_keys(&keys)?` 后即可释放临时键。Core 对保留至提交的副本另行计费。随后照常写出语义字节。并发的各次回调不得共享未同步的可变语义状态。

Core 在同一数据库的同一个事务中按文件和 provider 替换语义字节和键。改变候选规则时必须更新 Analysis 的版本或配置。未带凭证的旧行和未提交键均表示缺少投影，不能排除该文件。显式提交空列表表示该次提取没有键。取消、预算拒绝、键写入失败均不能发布半批。旧缓存无需重建表，首次提交键才创建投影表。

持久化键本身不证明全项目覆盖。它不授予源码访问权限，不允许用键缺失直接断言“无定义”。还须由宿主确认授权清单、内容和可信代次，并由语言验证候选与真实结果。重启、监听失联、同长改写、撤权、草稿等导致证据不足时，保留原有完整求解或明确返回未完成。本入口不会自动启用任何下游过滤。

候选表按文档编号划分物理段，让同一批的写入集中在较少的页。分段数不限制文件或结果数，查询必须覆盖所有有效段。Windows 隔离试验见 [Hadoop 同机对照](https://github.com/Hok1/hyper-lsp-core/actions/runs/52217208248)。在同一不可变公开样本上，旧两阶段 66.639 秒，新路径单线程 40.335 秒、四线程 21.239 秒、八线程 21.734 秒。四线程 Core 租约峰值 26,817,208 B，测试进程采样私有工作集峰值 59,117,568 B。12,509 次源码读取、11,992 次 Java 提取与写入，459 个端点一致。该试验在隔离适配器中使用已知不变的清单，仅证明写入、解析和指定查询，不等同于 Desktop 真实动态工作区就绪或 20 秒达标。

### 可信候选查询（Windows、SQLite）

候选范围只优化单个已绑定会话内的召回。它不产生 H1 的 Complete、Exact 或工作区 Ready，不改变旧协议。

1. 宿主在授权、内容、清单均已校准且持续受覆盖时提供 `WorkspaceFiles::trusted_epoch()`。变更可见前先退役旧代次。监听中断、溢出、根/身份变化和重新授权均需新绑定，代次不可回用。不能证明时返回 None。仅 `current() == true` 不足以证明。
2. 宿主在冷建或校准的同次正文读取中取得已保存 UTF-8 字节的 SHA-256，按真实内容提供 `confirmed_digest(uri)`。不可用长度、时间戳或未校准旧值替代。没有证明时返回 Ok(None)。遍历时会在回调内查询摘要和代次，宿主不得在调用 visitor 时持有这些方法需要的互斥锁。
3. 语言按分析器版本、配置、工程模型与候选规则维护 Analysis 身份。使用同一个 `handle_with_files` 句柄，在后台就绪阶段调用一次 `h.prepare_candidates(session, &analysis, &cancel)`。这一步校验清单、已保存摘要、整套键的完整性凭证及驻留正文一致性。以句柄和 Analysis 为单位持有返回的 CandidateScope，查询时复用。不要每次查询重新校准。
4. `h.visit_candidates(&scope, CandidateQuery { session, revision, analysis: &analysis, proven_keys: Some(&keys) }, &cancel, &mut visitor)` 只接收语言能证明为当前操作完整超集的键并集。草稿、新增、缺摘要、缺键、校验失败或配置不符的文件无条件交给语言。若草稿或配置改变其他文件的语义可达性，语言必须扩展键集或传 None。Java 需覆盖重载、继承、生成成员、调用点、Mapper 等相关关系。Rust 需覆盖 crate 入口、模块、可见性、重导出与 cfg，不可仅凭裸名称过滤。
5. 成功返回 true 仅表示候选遍历结束。访问顺序为未证明文件和分段内文档编号顺序，不能直接当作 H1 结果顺序。调用方负责按原规则排序、去重和分页，继续逐目标授权读取、语义判定及最终版本校验。访客只收集临时输入，保留数据必须计租约，不在回调中改库或向 UI 发布。完整候选仍可能产生语义 Partial。
6. 无权限、取消和 Stale 必须拒绝本轮暂存以及旧游标。覆盖缺失、旧库无凭证、无 SQLite、旧宿主、无证明或空键时使用完整授权求解，不能把 None/false 当成空结果。租约不足或缓存故障时丢弃暂存并按安全路径完整求解，无法完成则明确失败或 Partial。同一提供方写入或 SQLite 检测到外部写入时保守废弃旧证明，重建证明前可走完整路径。空投影和缺失投影含义不同。凭证检测意外损坏，不能防御可任意重写数据库和凭证的恶意进程。
7. 关闭会话、失联或撤权时释放 CandidateScope。它不持有 Runtime 和正文，但持有受预算约束的索引成员位图和未证明路径。不要把它复制到另一工作区、工作树或同名重开的会话。

复跑命令为 `cargo test --locked --offline -j1 --all-features --test persisted_facts candidate_scope -- --nocapture`。合成测试覆盖 100 与 10,000 个无关文件、尾部真实匹配、草稿隔离、损坏和陈旧状态。语言侧还必须使用其真实工程对照完整求解的所有有序端点，故意提供错误键的对照应能被语言验收拒绝。

### 隔离候选 · 仅草稿变化后的保存态复用

Windows + SQLite 下，在无草稿的已校准句柄上取得一次保存态证明。保留同一个会话和同一个可信清单 Arc。应用纯 Edit 或 Close 后使用新句柄。

```rust
let h = session.handle_with_files(files.clone());
let scope = h.rebind_candidates(session_id, &previous, &cancel)?;
```

- 仅对实际前进的会话版本尝试。旧句柄、票据、游标和语义闭包全部丢弃。相同版本的新绑定、清单对象更换、起点含草稿、保存态变化、可信代次缺失或变化均不能走此捷径。宿主必须在外改、改名、权限变化或监听失联前退役旧代次，恢复后不可复用代次号。无法保证时返回无可信代次。
- 新证明共享已验证的保存态成员位图和未证明路径，另按租约记录当前会话全部草稿路径。遍历先交付现有草稿（含新增），对应保存态路径不重复交付。关闭草稿后依据保存态重新筛选。新证明可继续重绑定，无需保留历史链。
- Rust 需用当前文档和所有受影响草稿重算模块入口、依赖、可见性和 cfg 等闭包。仅在证明键集覆盖所有相关保存文件后使用 visit_candidates。若无法在查询前确定影响范围，走完整授权求解。不能把草稿 URI 必达当作其新增依赖也必达。不要复用上轮 Prepared 的待处理集。
- Ok(None) 或预算不足时使用完整授权路径。取消、撤权、过期均丢弃本轮结果。同提供方写入或数据库外部变化会使证明失效。重开、切换工作树或替换会话后重新校准。没有 SQLite 的消费者保留原路径，旧宿主默认返回 Ok(None)。
- 复验命令为 `cargo test --locked --offline --all-features --test persisted_facts rebind`。仅验证 Core 成员范围，不代表 Rust 语义或 Desktop 响应达标。

### 可选的已校准投影读取（Windows + SQLite）

适用于持久事实已经包含完整文件级信息的 Provider。H1 和 SQLite 格式不变。语言先更新 Analysis 版本或配置，在同一次提取中通过 FactWriter::candidate_keys 一次提交原有候选键、操作专属版本标记和完整的召回键。标记必须是保留键，只有能证明完整时才写入。确实没有符号的文件也写标记。语法缺口、未知语义或旧数据不能补签。对旧版事实按保存文件重新提取，仍用原库，无需手动清除。

1. 宿主在 WorkspaceFiles::authorized_digest(uri, epoch) 同时验证当前路径读取权限与可信保存态摘要。返回 SHA-256 前核对授权、工作树和连续有效的清单代次。拒绝越权，无法证明返回 None。监听失联、外改、权限或成员变化前退役代次，重校准后使用新代次。旧宿主默认不支持。仅有 confirmed_digest 或 mtime 不足以启用。
2. 干净绑定调用 h.prepare_projection(session, &analysis, marker, &cancel)。Core 检查每个文件的摘要、身份、密封键集及对应文档的标记位。缺失、空清单、草稿起步或旧宿主无法取得证明。只在相同绑定、分析身份和标记下复用，纯草稿编辑可按上节 rebind_candidates。
3. 调用 h.visit_projected(&scope, marker, query, &cancel, &mut visitor)。Provider 保证 CandidateQuery::proven_keys 覆盖操作全部相关输入。必要时用完整标记遍历全部文件。回调接收 URI 和 Projected::Saved(&[u8]) 或 Projected::Draft。保存字节仅借用到此次回调结束，解码、复制、排序和页面须另计租约。草稿使用当前会话授权读取，重新求解受影响依赖。Core 不定义名称匹配、类别、排序或语言完整性。
4. 回调在运行时锁外执行，仅暂存。true 表示遍历成功。false、None、租约或缓存不可用时丢弃暂存，执行完整授权路径，不能宣称空集或 Ready。取消、撤权和 Stale 拒绝交付。语言与宿主按原规则绑定请求、版本、清单、会话、查询、排序、页大小及相邻偏移，最终复验后交付。候选证明不可替代用户打开文件时的目标核验。

复验用 cargo test --offline --locked --all-features --test persisted_facts verified_projection -- --show-output。测试 Provider 用单字符召回和有界页面模拟两个独立窗口，实际范围、组合排序与 Desktop 响应仍需各消费方验证。

### 混合清单与有序消费（可选，Windows SQLite）

此路径复用同一保存事实、候选键和密封事务。原有 prepare_projection 与 visit_projected 保持原行为。旧宿主不支持以下能力时走完整授权求解。没有新的 H1 字段或数据库。

1. 在干净可信绑定上调用 `h.prepare_partition(session, &analysis, marker, &cancel, &mut classify)`。回调接收 URI 与已授权的保存态 SHA-256。调用方需基于完整工程模型、分析版本、操作和输入摘要证明每项角色。全是本分析器输入时可全部返回 Member。
   - `ProjectionRole::Member` 要求相同分析身份、完整载荷和密封标记。缺任一证据均无分区证明。
   - `VerifiedContext` 表示当前分区不产生该文件的结果，且其语义影响已经按本摘要纳入求解。例如经验证的 Cargo 清单或 Maven 工程模型。另一生产者有结果时必须独立取得它的完整证明并按原顺序合并，不能从单一分区推出跨语言完整。不可仅凭后缀、清单数量或分析器未识别而跳过文件。
   - `Unknown` 使整个证明不可用。校准不会绕过上下文文件授权。任何影响语义的上下文变化须退役旧代次或显式失效。旧 visit_candidates 不接受这种有排除项的证明。
2. 调用 `h.plan_projection(&scope, marker, query, &cancel)`。仅接受 prepare_partition 或其合法重绑产生的证明。每次独立查询建立一个计划，绑定原会话、清单、分析器、操作标记和候选集。调用方将计划与原请求、精确查询、票据、相邻偏移和页大小一起保存。不能复用于不同查询。无证明或没有完整召回键时完整回退。
3. 重复调用 `h.next_projected(&scope, &mut plan, &cancel, &mut visit)`。true 恰好消费一个文件，false 表示穷尽。URI 按清单 UTF-8 字节序，草稿同 URI 遮蔽、不同 URI 按序插入，包括新文件。重绑后语言必须重算草稿影响范围；如角色、依赖或配置发生不确定变化，丢弃分区并完整求解。回调仅借用一个保存载荷，或收到 Draft 后按现会话求解。出错或取消会废弃余项，旧计划不能继续。
4. 语言按原声明顺序保留重载与多重集，提供匹配名、展示名、kind 和完整 UTF-16 范围。仅在原有顺序与 URI 顺序等价或可证明有序合并时采用。可在同一版本化载荷中先放长度定界的紧凑字段，跳过大语义体的反序列化。Core 仍校验并读取完整文件级字节，当前没有分片读。变更编码必须升级分析版本并重建。没有独立符号库。
5. Provider 对页内剩余项计租约并在下一页先继续消费。宿主按已有路径和完整范围去重、维持原有批次顺序与过滤规则。只有穷尽全部必要分区、草稿、页内余项且最终复核成功后才知道精确总数。若界面要求第一页附精确总数，应等待查全或使用已有经证实的计数。不可将首批、文件数、候选数或单个分区完成当作全集。语义不确定仍保留 Partial。
6. 每个计划在 Windows x64 预留每成员 16 字节的编号与排序空间，另有分区位图、单文件载荷和消费者租约。计划穷尽、丢弃或失败时归还。预算不足时走完整路径，不能截尾。完整的测试调用示例见 tests/support/verified_projection.rs，命令为 `cargo test --locked --offline --all-features --test persisted_facts verified_projection -- --show-output`。

### 可选的独立紧凑段

完整事实和独立段由同一个分析器一次产生。SQLite 在首次使用时按需增加 candidate_section 表，复用 candidate_doc 的文档编号、密封凭证、删除生命周期和原 FULL 事务。无需第二个库、第二遍解析或手动删除旧缓存。

- 生产者升级 Analysis 的版本或配置。对授权保存输入，在 wants_candidate_keys 为真时先调用 candidate_keys，再调用一次 candidate_section(marker, bytes)。标记必须在密封键集中且代表本操作完整，不能为缺失的语义签名。继续用 append 等原入口写完整事实。Provider 负责输入和解码暂存租约，Core 为独立段的副本计费直到事务结束。一次批次任意一项失败，整组不发布。
- 对旧库先按原流程授权、核对内容、按新分析版本后台增量补建。旧行缺段或验证失败均不能视为就绪。若已有同版本坏记录，需要对已知受影响 URI 显式 invalidate 后重算。不可用旧标记推断新段已经写入。关闭后正常重开仍须校准，每个成员检查一次段内容、摘要和密封凭证，查询仅读取候选段。
- 调用 prepare_section 代替 prepare_partition，入参相同。使用原 plan_projection，以 next_section 代替 next_projected。Projected::Saved 此时只借用当前段，Projected::Draft 仍按会话正文实时分析。两类消费入口不能交叉使用。非连续可信清单、授权不足、未知成员、旧数据或预算压力按上节回退。只能在穷尽全部必要结果与复核后发布精确总数。
- 不应在完整 Unit 后再附加同一份紧凑段。语言负责紧凑编码、相同符号多重集和稳定排序。Core 不解释字节。磁盘开销包括 SQLite 数据页、标记、摘要及回滚日志。实际耗时须分别测校准、首批可交付和完整耗尽。Core 夹具不代表用户端到端 P95。
