# Windows x64 0.1.2 资源回收与验收

上一版本 c858cb3d92c7a27d12889955dde39d75f1a446bd 保持有效。本补丁没有新公共接口、协议、依赖或常驻服务。本机不编译。[候选 817f189 的 Windows CI](https://github.com/Hok1/hyper-lsp-core/actions/runs/51604927405) 两项均通过。正式发布以同一发布提交的 main 验收为准。

## 两个 Core 反例

1. [共享预算](../tests/shared_facts.rs)中，两个 Worktree 使用同一 512 字节 Budget，P、Q 各声明单次 512 字节。A 的 P 提取后只剩一份很小的事实。外部读取期间 B 必须拒租。释放外部读者后，旧实现仍只在 B 内找可淘汰项，必须等 A 完全断开。候选通过同一 Budget 上的弱引用找其他空闲工作区，先本地回收，再非阻塞尝试其他工作区。只回收无外部读取者的结果，从不跨域返回内容、共享 URI 或自动提升额度。忙碌工作区允许拒租。不会遍历源码树。
2. [磁盘总量](../tests/index.rs)中，目录顺序为未知格式、活动缓存、闲置缓存、孤立日志及重复目录。旧实现遇到未知格式会提前返回，且没有主库的同名日志可能成为删除对象。候选按已注册目录去重，统计主库、日志和已隔离的 .bad 文件，保留陌生格式、活动项目和无主日志，仅在超额时探测候选库。仅当可确认是 Core 格式且持有独占锁时回收。无法降到上限时返回 BudgetExceeded，不把不可删的占用算作已清理。

## 现有宿主入口与未解决边界

- Desktop 仍负责授予规范根、Worktree、授权代次和私有缓存目录。域内共享 Runtime，域间只共享预算。正常退出排空在途查询并释放所有 Handle、Session、Runtime 克隆。撤权必须调用 try_revoke；授权变化或异常退出拒绝时使用新授权域及新目录，勿把旧目录手工标记为正常。失效屏障与重开行为由[原发布测试](../tests/persisted_facts.rs)覆盖。
- open_cached 的 disk_bytes 是单项目限额。全局清点必须把所有已注册的应用私有目录一次传入 index::trim_caches，禁止传入用户工程目录。建议在准入及闲置回收时按 GLOBAL_BYTES 调用，活跃写者仍可能在两次清点间增长。若需要严格的跨进程写前硬限额，必须先明确目录注册和并发写者协调，不可声称当前已提供。全进程新增内存需 Desktop 按 Private Working Set 对照采样。
- Runtime::apply 会持有传入的基础 Arc，最后一个连接释放不等同于销毁 Runtime。不要全量预装文本。宿主知道已授权文件长度时可在读取前用同一 Budget 预租源字节，保留到所有快照释放。替换期间两代快照同时存活应同时计费。不能为了释放文本将文件伪报 Deleted。现有 Snapshot.text 允许独立克隆，Core 无法跟踪外部最后一个文本读者。若要求自动精确计费，需要协调带租约的来源句柄或另行约定预留策略。直接修改 Budget::new 计费会破坏现有小预算调用者。
- [消费者夹具](../tests/resource_lifecycle.rs)用同一 8192 字节预算安排 1024 工作区任务、4096 源文本和 3072 提取额度，并检查两个会话复用 Arc。另一夹具使用 H1 真实响应样本，同一请求仅解码一次，跨失效不得复用旧视图。Session::facts 返回的热读 Arc 已能共享字节，未发现 Core 热命中主动再次解码 JSON 的调用。是否需要跨请求缓存已解码对象，仍须从语言侧测量解码次数、绑定耗时、实际展开字节与历史版本持有量。当前不引入第二个缓存。
- 源码计量示例只说明公开入口可实现的生命周期。未自动覆盖进程全部来源、第三方分配、所有 SQLite 用量或任务间缓存。跨 Runtime 回收仅适用于共享 Runtime 内部申请的工作与事实租约，直接调用 Budget::reserve 仍按原约定拒绝超额请求。

## 复现与验证

测试先行提交 833d6b6 可用于复现两个反例。在 Windows x64、既有依赖缓存下可执行以下命令。

~~~powershell
cargo test --offline --locked -j1 --all-features --test shared_facts one_budget_can_reclaim_idle_facts -- --test-threads=1
cargo test --offline --locked -j1 --all-features --test index global_quota_counts -- --test-threads=1
cargo test --offline --locked -j1 --all-features --test resource_lifecycle --test shared_facts --test index --test persisted_facts -- --test-threads=1
cargo clippy --offline --locked -j1 --all-features --lib --test resource_lifecycle --test shared_facts --test index -- -D warnings
~~~

候选阶段本机仅运行 rustfmt 静态检查、git diff --check 和 Python 内存 SQLite 中的格式识别 SQL。无 records 表时没有返回行，有表时分别读取版本 1 和 99。此检查不覆盖 Rust 分支、Windows 文件锁或实际回收。

[首次 Windows 运行](https://github.com/Hok1/hyper-lsp-core/actions/runs/51604533743) 的全功能配置有两项磁盘测试失败。SQLite 在只读探测期间可能创建 WAL 和共享内存文件。修订版在独占锁内确认库格式后重新检查四个固定路径，断言所有相关文件均已回收。额外的并发回归让两个 Worktree 各尝试 128 次拒租，对完成设置超时，释放固定租约后确认两边均可继续申请。CI 输出测试夹具中的实测字节，不能替代 Desktop 进程树内存验收。

候选实测为全功能 94 项、默认与无默认功能各 56 项。源码预留夹具的显式租约峰值 8192 字节，解除连接后 5120 字节，释放后归零。磁盘夹具保留 4123 字节，含 4096 字节未知格式文件。
