# Windows x64 · Core 0.1.1 共享事实持久化

本版本仍默认使用内存。嵌入库启用 sqlite 后可选择 [Runtime::open_cached](../src/shared.rs)。[SQLite 存储](../src/index/store.rs)复用 Core Index、锁和项目页限额。无需新服务、网络、额外数据库依赖或改动 H1。发布 ZIP 只提供可选夹具 CLI。

## 宿主接入

1. 以发布 manifest 的 sdk_pin 作为所有语言与宿主唯一的 Git rev。由宿主生成稳定的不透明 scope，绑定规范根、Worktree、工作区和授权代次。只有同一持续有效的授权允许跨正常重启复用。撤权再授权必须使用新 scope 和新目录。
2. 每个域只打开一次，目录必须是绝对路径、私有、受宿主管理，位于工程之外。不得重用旧语言数据库目录。只向受信的注册方传 Runtime，向查询适配器传 Session。同一实例的各提供者共用一个数据库。相同目录并发打开会返回 Conflict。
3. 依次 install、apply、session、view、facts，见[共享入口](shared-facts.md)。每次启动都要重新确认授权并提供当前已保存的文本，不能从数据库枚举或恢复工作区。用 Saved 逐份按需提供，Rescan 仅接受完整清单。读不到的文件不提供，不能凭缓存声称结果完整。未保存文本只能通过带 session 的 Edit 进入内存。
4. 每个 provider 一份当前配置。编码或提取逻辑改变须推进 Analysis.version，config 使用不含秘密的稳定配置标识。依赖、编译目标、模块可见性等变化通过 invalidate 提交受影响的消费者 URI，离线变化须在查询前对账或更新配置。多文件语义绑定仍由语言完成。不可只用名称、内容相等或缓存命中推断 exact。
5. 不再由各语言同时维护第二份长期缓存。只持久化有界、确定性、可验证的文件局部事实。Core 只看到 opaque 字节，不能替语言判断载荷是否含全文、AST、草稿或秘密。编码器必须排除这些内容；跨文件绑定和临时错误不要作为成功载荷提交。
6. 正常退出释放所有 Session、Handle 和 Runtime 克隆，保留可复用事实。撤权用 try_revoke() 检查清理结果，旧 revoke() 保持兼容。必须先停止派发新请求并阻断已交付结果的后续展示。

~~~rust
use hyper_lsp_core::{Budget, Result, shared::Runtime};
use std::{path::Path, sync::Arc};

fn open(scope: &str, root: &str, dir: &Path, budget: Arc<Budget>) -> Result<Runtime> {
    let rt = Runtime::open_cached(scope, root, budget, dir, 100_000_000)?;
    let stats = rt.cache_stats()?;
    if stats.reserved_bytes == 0 {
        eprintln!("memory only {:?}", stats.last_error);
    }
    Ok(rt)
}
~~~

## 复用、失效与降级

- 会话授权及输入检查先于事实读取。内存命中直接复用 Arc。冷查对当前基础文本计算 Windows CNG SHA-256，按 URI、provider、版本、配置和摘要查找。校验和绑定工作区、根、所有键、源摘要和载荷。校验可检测意外损坏，不抵御能任意修改私有缓存的攻击者。
- 每个 URI、provider 只保留最近一次写入。首次确认来源不会扫库或预热。结果提交前在运行时锁内复核票据，SQLite 单文件事务写入。显式失效按批事务删除，改名清除两端，删除使所有提供者的基础事实失效。独立事件跨调用的可见性由宿主排序。H1 和 Hosted 仍需交付检查。
- 未知格式或不可读数据库可退回内存，cache_stats 给出 last_error 和零连接租约。不同域或未正常关闭的目录返回 Denied，不能绕过隔离继续打开。旧专属目录保留给宿主管理。部分损坏的行不会直达，回退到重新提取。写入超限可继续使用正确的内存结果，writes 不计失败，错误可从统计中读取。
- 复用前要求持久化的正常退出标记，进入使用前先将标记置为不可复用并同步。撤权、清理失败、进程强制退出均不产生正常退出标记。撤权即使遇到数据库锁也阻断当前读取和在途提交。依赖失效被锁时切换为内存并隔离旧目录。需要恢复时，在宿主重新确认授权后使用全新的私有目录。语义阻断不等于存储介质安全擦除，也不会收回已交给调用者的 Arc。
- 打开时从共享预算预留 524288 字节。SQLite 页缓存目标为 256 KiB，关闭 mmap，按需用 sqlite3_db_status 采样。主库页上限为传入磁盘额度的三分之一向下取整，另留回滚日志余量；允许传入 524288 至 100000000 字节。统计项 database_bytes 是主库页数乘页大小，不含瞬时日志。宿主继续用 index::trim_caches 对已登记的闲置目录执行全局预算。SQLite 缓存目标和显式租约不等于系统强制的总内存上限。

## 本地验证

Windows x64，Cargo 1.97.1，串行离线 debug。见[持久化测试](../tests/persisted_facts.rs)。

~~~powershell
cargo test --offline --locked -j1 --all-features --test persisted_facts --test shared_facts -- --test-threads=1 --nocapture
cargo clippy --offline --locked -j1 --all-features --lib --test persisted_facts --test shared_facts -- -D warnings
~~~

三个独立进程读取两份极小 JSON，真实 Tree-sitter 解析数依次为 2、0、1。一次观察中，打开耗时 26.505、15.906、13.734 ms，随后两文件首查合计 9.284、0.645、5.142 ms。第二会话热读分别为 41、11.9、19.8 微秒。重启命中 2 条、写入 0 条，改动一个文件后命中 1 条、写入 1 条。SQLite 主库 36864 字节，正常重启后页缓存采样 22424 字节。压力用例主库上限 172032 字节，超限写入计数 0，显式租约峰值 824288 字节。该小样本不代表真实语言项目或 Desktop 性能。单文件同步事务的冷建总耗时、整机内存、三语言语义准确率需下游另验。

### 托管库的物理布局

新建托管库的 shared_facts_v1 用普通行表及 SQLite 自动维护的唯一主键索引。大载荷保存在表中，按 URI 与 provider 查找时使用较小的键索引。旧版 open_cached 新建库沿用 WITHOUT ROWID。两种入口对已有表均保留原布局，不迁移、不清空、不执行 VACUUM，仍按授权、分析版本、配置和当前正文摘要校验。已有库不会自动获得新布局的提速。索引页同样计入数据库大小、事务准入与回滚预算。DELETE、FULL、清盘围栏、独占授权和 H1 不变。

用 `cargo test --offline --locked --all-features --test persisted_facts managed_` 复跑旧新布局互读、同长变化、事务内第二行失败和重试。另由全量 CI 验证低盘保护和子进程中止恢复。Windows [Hadoop 隔离对照](https://github.com/Hok1/hyper-lsp-core/actions/runs/52210334799/job/161452519824)中，11,992 行新建库 467,894,272 → 448,765,952 B，定义 4.610 → 2.139 秒，459 个端点一致。此单轮数据未达到交互目标，不能外推为每种载荷都节省空间。授权范围内候选过滤是独立的后续工作。
