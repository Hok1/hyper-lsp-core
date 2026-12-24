# Windows x64 统一索引审计与迁移提案

审计基线为 [SDK ac5c76afda7f66d0abe32e25f8e9d35a874f4aac](https://github.com/Hok1/hyper-lsp-core/tree/ac5c76afda7f66d0abe32e25f8e9d35a874f4aac)。[v0.1.0 发布提交 dded0cb8bf072bd0d2295c5baafb8c0a08299f5c](https://github.com/Hok1/hyper-lsp-core/commit/dded0cb8bf072bd0d2295c5baafb8c0a08299f5c) 与 SDK 的 src、Cargo.toml、Cargo.lock、docs/contract.md 无差异。本报告仅供决策，未新增接口、表、版本或依赖。

**结论**　可以复用事务、文件级 facts、符号分页和资源工具。当前没有自动跨会话合并分析、启动校验、通用语义查找或统一资源治理。建议先用一个共享运行时串起存量能力，补上有权限和版本约束的读写边界。保留语言语义结构，待三仓拿相同样本验证后才决定替换哪些缓存。

## 1　可从源码复核的行为

| 路径及调用链 | 现状及边界 |
|---|---|
| [LanguageProvider、collect 与 Delivery](https://github.com/Hok1/hyper-lsp-core/blob/ac5c76afda7f66d0abe32e25f8e9d35a874f4aac/src/lib.rs#L129-L210) → [HostServices](../src/host.rs#L141-L165) | attach 由 Provider 实现。Handle 带 workspace 与 Arc 宿主。collect 调用 query 并核对交付。HostServices 有读文本、枚举基础 URI、变更、订阅与提交，submit 默认 Unavailable，没有通用 facts 读取。Description.index_version 未接入数据库验证。[HostedProvider](../src/hosted.rs#L164-L178) 的结构与关系由 Provider 供给，校验器不生成语义。 |
| [MemoryHost::indexed](../src/host.rs#L173-L236) → [read/apply/release](../src/host.rs#L301-L446) | indexed 取数据库 revision，接收调用者预装的 base。每个 host 自建预算、文本表、overlay 表和可选单连接锁。同一 host 的会话共享基础 Arc，基础文档版本固定 1。Edit/Close 只改 (session, URI) 覆盖，不推进磁盘 revision。release 清覆盖。Saved 不自动关闭其他会话的覆盖。list 仅遍历 base。事件只带 revision/pending，64 容量满时移除订阅者，调用者须重订并校准。 |
| [apply](../src/host.rs#L394-L438) → [replace_pending](../src/index.rs#L82-L149) → [submit](../src/host.rs#L237-L276) | 保存、删除、改名、Rescan 先形成差量，事务移除旧事实并标待处理，成功才发布基础文本。调用方另行分析并提交，通常两次 revision。submit 校验预期 revision、根、非空事实所属基础文件、Symbol/Route URI，未验证事实取自哪份文本。提交事件 pending=false 不保证其他待算项已清空。 |
| [Index::open/replace](https://github.com/Hok1/hyper-lsp-core/blob/ac5c76afda7f66d0abe32e25f8e9d35a874f4aac/src/index.rs#L24-L149) → [add_derived](../src/index.rs#L207-L230) | WAL、workspace 校验、user_version 0/1、即时写事务、预期 revision、重复 URI/取消回滚。递归按 Edge.target 与变更 URI 相等找反向闭包，整批先清再写，空 facts 表示移除。未同批重交的依赖方失效。派生表版本落后可扫描重建。工作区键、私有目录和 Worktree 映射由调用者提供，数据库不会自行认证物理根。 |
| [Fact](../src/host.rs#L53-L80) → [ReadSnapshot::get](../src/index.rs#L151-L164) | 每 URI 一条 JSON BLOB。File.digest 为调用方字符串，未计算或比较，complete=false 进入 incomplete。Symbol 派生名称，Edge 未区分 relation 即参与依赖；若 target 是 symbol ID 则不会匹配文件事件。Route、Extension 可随 URI 读回，无键查找或类型校验。get 整条解码，无行内分页，空结果无法区分失效、缺失和无事实。Extension 的字节序列经 JSON 数组可能膨胀。直接持有 Index 的可信调用者可读，MemoryHost 封装后无等价通用读口。 |
| [ReadSnapshot::symbols](../src/index.rs#L372-L459) → [MemoryHost::workspace_symbols](../src/host.rs#L577-L600) | 按 workspace、revision、游标检索；instr 子串排序、LIMIT+1/OFFSET 控制返回量，扫描、排序和深页成本仍可增长。任何 incomplete 使符号页 Partial。当前会话遮蔽磁盘命中，可能出现空页带后页，不自动补草稿。不能用全局 incomplete 代替单次定义路径证明。 |
| [ReadRoot 与 Inventory](../src/host.rs#L449-L573) | 授权根相对路径、拒绝遍历和符号链接、限长 UTF-8 读取。scan 有数量和取消限制，长度与修改时间只作提示。同长同时间替换仍可能漏报。with_dependencies 接受预授权快照，没有自动撤权或版本传播。 |
| [parse](../src/parser.rs#L5-L39)、[Worker 与 HotCache](../src/scheduler.rs#L124-L285)、[Budget](../src/host.rs#L81-L140) | 每次 parse 新建解析器，无旧树复用，回调返回自有值，超时检查无法强行中断提取回调。Worker 每实例一线程，按任务预留固定字节，抢占需协作，溢出需外部校准。HotCache 可共享 Arc 预算，读者持有时租约继续计费。没有自动绑定到 host、解析器、SQLite 或语言缓存。 |

磁盘 [limit_bytes/trim_caches](../src/index.rs#L273-L371) 需显式调用。项目 100,000,000 和全局 1,000,000,000 字节是磁盘常量。主库页限制不覆盖 WAL、临时文件或进程内存。连接 cache_size=-1024 不是总内存上限。recover 仅限独占启动，未知 schema 不改写。长读快照会影响 WAL 回收，MemoryHost 持锁查询也可能阻塞写入。

Core 无自动持久化整份源码或 AST 的路径，但 base 会常驻传入文本，多个 host 可各自加载全量并重复分配预算。Extension 与语言自有对象的内容无法由上述代码推断。现有测试证明重启可读，不证明启动后自动跳过解析。三仓是否各自保存全文、语法树、图或独立库，须由各仓调用链与计数作证。

### 最小反例（源码推导，未运行新增测试）

1. 同一 URI 先交 P 的 Symbol，再按新 revision 交 Q 的 Route。records 以 URI 唯一，后者覆盖前者，Extension.provider 不能隔离整文件替换。
2. S1 Edit 后从 read(S1) 提取草稿，使用仍有效的 revision 误调 submit。基础 URI 存在且归属正确时没有来源凭据可供拒绝。正常 Edit 自身不写库。另一风险是 S1 修改被引用文件，当前文档版本不变，查询仍需验证依赖覆盖代次。
3. 重启后传入新 base 配旧库，或新增一个原先不存在的同名导出。indexed 不比较 digest，旧图也没有指向新 URI 的边。只依赖反向边可能保留过期直达。
4. 同一根、不同授权或构建配置误用同一 workspace 字符串。数据库无法识别差异；同一文件在不同语义上下文中也不能只以内容摘要复用最终绑定。

## 2　最小迁移方案（待确认，以下名称均为草案）

**职责**　Desktop 仅授予根与外部依赖访问、传入工作区/Worktree/会话身份、配置及其变更、已确认保存事件与生命周期。监听、撤权和最终交付权限检查仍由宿主控制。Core 拥有私有缓存目录、文件清单、持久层、调度、并发去重、内存和失效。语言库保留项目模型、模块可见性、类型与重载、关系、路由绑定和完整性判断。复用现有 H1 和 Hosted 查询输出，禁止根据名称相同或事实存在推断 exact。

**建议先加可选嵌入适配器**，独立于现有 trait 与公开枚举。语言实现提取和查询，Core 将绑定视图注入适配器，旧 Provider 继续原路径。

- Runtime.attach(scope, grants, provider) 返回共享工作区的会话句柄。scope 绑定可信根身份、workspace、Worktree、授权域，隔离不同权限的读写，同域同根共享一个基础库和写队列。进程级预算下分工作区租约，禁止每次 attach 重置额度。
- Session.apply(changes) 复用 Change。另由宿主明确通知授权代次和配置变更。Session.view(request, cancel) 固定基础 revision、会话覆盖代次、权限代次和分析上下文。View.read_many(keys, byte_limit, cursor) 返回有界事实及每键 Ready、Missing、Pending 或 Incompatible，拒绝未授权读取，不泄露键存在性。过期游标失效。先实现 URI 批读与 provider 限定的精确键分页，反向关系按实际需求补索引。
- Core 调用 Analyzer.extract(受限输入, cancel) 得到事实、依赖及覆盖范围。语言只返回结果，Core 以调度时签发的基础输入凭据复核摘要、权限、配置和依赖后原子发布。草稿只能进入会话内存。旧 submit 不暴露为新路径任意写口；凭据不可由草稿获得。语言查询通过同一视图按需解码，自行判定候选与 Partial。交付前再验源、目标和所读依赖。
- 最小逻辑键为 (scope, provider, 分析上下文, URI, 提取器/编码版本)。记录内容摘要、完成范围、依赖指纹、生成代次。分开存可复用文件局部事实和依赖上下文的绑定结果。保留公共 Symbol/Route 等投影，语言专属类型使用有版本、有长度限制的 opaque 数据，语言负责解码；可附按命名空间隔离的精确查找键。依赖用显式文件、配置、包、未命中查找域等键，避免混用语义 Edge。先不建语言专属 DB 或通用类型系统。
- v1 可先用只读适配器验证已知 URI 的解码。缺失来源或版本证据的旧行不能直接成为可信命中。若需要多提供者独立更新，优先另开隔离的版本目录，旧库只读保留，禁止新旧写者交叉。新增常驻空间、格式、淘汰策略需确认后实施。

### 初始化、增量与资源边界

1. 授权后打开共享实例，校验权限、schema、provider 版本与配置。只保留路径清单和紧凑摘要，按需限长读。可信变更日志有缺口则重核内容摘要，必要时重读文件，重读次数与解析次数分开计。相同基础输入和分析上下文的并发请求合并，一位等待者取消不取消仍有读者的工作。
2. 命中已验证事实就跳过提取。缺失时按需优先补当前查询，后台逐批补齐；批次必须共享完整模块上下文。每批原子发布，失败保留待处理标记。解析或 I/O 不持长写锁，短读快照结束后再做昂贵推断，输出前复核代次。
3. 保存按宿主确认内容更新，删除留失效信息，改名同批删除旧位置并引入新位置。更新反向依赖和未命中查找域；实现体改变可仅更新局部结果，只有语言证明导出不变才能停止传播。配置、依赖、编码版本变化按受影响范围重绑定或重提取。无法证明范围则保守标记相关域 Partial 并重校准。无关域不阻断完整定义查询。
4. 覆盖仅在本会话遮蔽基础文件及受影响的绑定，Close/release 清理；撤权先阻断读写与在途交付、取消工作、淘汰相关缓存，再按确认的保留策略清除派生数据。已撤权结果不得通过重启恢复。语义缺证据保留候选或 Partial，取消、过期、拒绝访问分别处理。
5. 统一计费文本、提取临时量、解码、页、热缓存和固定读者，限制并发数、文件字节和页字节，拒租时暂停后台或返回降级。分别记录 SQLite 页、WAL、临时文件和 Windows Private Working Set。超出时先回收未固定缓存再退让，不能以漏掉竞争候选换取直达。最后会话释放后停止后台工作并关闭闲置连接。

## 3　Windows 实测与下一步验证

本轮 Cargo 1.97.1，既有离线缓存，单构建任务、单测试线程。执行以下命令，40 项通过，0 失败。首次准备测试目标有 Windows 链接器输出警告，未阻断执行。

~~~powershell
cargo test -j1 --offline --locked --all-features --test index --test host --test runtime --test g3_delta --test hosted --test query_coverage -- --test-threads=1
~~~

| 入口 | 通过数 | 已证实的范围 |
|---|---:|---|
| [g3_delta](../tests/g3_delta.rs#L38) | 1 | indexed → submit → workspace_symbols → 保存、旧页拒绝、草稿遮蔽、增删、重开。事实由测试提供 |
| [index](../tests/index.rs) | 11 | 原子替换、传递失效、重启、损坏恢复、分页、重载与隔离 |
| [host](../tests/host.rs) | 7 | 会话、权限、目录读、事件和租约 |
| [runtime](../tests/runtime.rs) | 6 | 预占、合批、解析限制、缓存租约 |
| [hosted](../tests/hosted.rs) | 9 | 可选结构与关系的交付校验 |
| [query_coverage](../tests/query_coverage.rs) | 6 | 查询完整性正负例 |

### 待批准接口后的 TDD 顺序

用计数假分析器、受限假宿主和临时私有目录，通过公开入口逐项先红后绿。只断言返回值、分析次数和资源计数，不依赖内部表名。

1. 两会话并发读取同一基础文件，屏障制造重叠，断言同上下文提取一次、取消一个不影响另一个。不同 Worktree、授权域或分析配置不得误用绑定。
2. 关闭全部句柄再重开，内容未变提取与重绑定均为零。同长同时间替换、配置变化、版本不兼容应命中对应失效分支。
3. A 依赖 B、B 依赖 C、D 独立。保存 C、删除、改名、新增同名竞争者、依赖变更逐项核对受影响集合。记录提取与重绑定两套计数。两个 provider 同 URI 分别替换后互相可读；取消或崩溃不得留下半批。
4. S1 草稿遮蔽、S2 基础命中；修改被引用文档使旧页失效。草稿提交、撤权期间在途发布、关闭后重开都不能读回私有哨兵，检查持久层及 WAL 无草稿载荷。
5. 公共夹具覆盖唯一完整、无关缺失、路径缺失、同名竞争、重载及翻页。H1 和 Hosted 对齐位置与标识，错误直达为零；同时比较正确直达率、候选召回、Partial 数，防止全部降级伪通过。
6. 小额度、固定读者、重复 attach、队列溢出、深页和大事实拒租，验证峰值、拒租、回收、取消延迟与校准。实际内存以 Windows 进程采样另验。

**真实样本计划**　待三仓提供各自已授权且版本固定的样本与独立入口。相同代码、配置、查询及预期位置，分别跑旧入口和新适配器的冷启动、热查询、重启、双会话和单文件变更。Java 核对依赖与重载，Web 核对别名、路由和 HTTP 导航，Rust 核对跨批模块与 cfg 竞争。按语言报告命中分母、错误直达、候选与缺失、解析次数、读取字节、首查与更新 P50/P95、峰值及空闲回落、持久库和 WAL 字节。真实样本、性能和 Desktop 整机均未在本轮执行。

**决策顺序**　三仓先交语义键、依赖粒度、权限与缓存证据；共同确认接口、存储隔离与清理语义、资源门槛和可接受降级后，再做 Core 最小实现与固定新 SHA。各语言逐一对照验证并保留回退，最后由 Desktop 接入。现有 v0.1.0 和 SDK pin 不动。
