# Desktop G3 · 文件级符号增量核对

**结论**　已知路径的保存、新建、删除和符号召回可以用现有 Core 完成，不需要逐次扫描源码目录。条件是宿主已有可信文件清单，语言侧能给出受影响文件的完整事实。返回页有上限，SQL 扫描量、依赖闭包和总内存没有同等上限。Core 不从源文本自动提取符号，也不推断 crate 边界。此次无需改 H1 或升级依赖。

只读参照 Desktop G3 report.md（生产源码 e5bf0987）。10k 三轮 ObsidianSentinel 最终确认 2190–3614.1 ms，保存到符号行号更新 2300.4–3785.8 ms。前者不是首屏计时。以下路径尚未在 Desktop 上实测，不能据此判定 500 ms 门禁通过。

## 入口与所有权

Desktop 对现有同源同 rev 依赖启用 sqlite。先核对 cargo tree 中只有一份 Core 和兼容的 SQLite 原生链接。每个授权工作区、Worktree 与环境配置各有独立的应用缓存目录和唯一写入协调者，三种语言共享同一工作区库。语言侧不直接开库。

~~~toml
hyper-lsp-core = { git = "https://github.com/Hok1/hyper-lsp-core", rev = "c3364269ae39f4f2d31e91491e23af947de7364d", default-features = false, features = ["sqlite"] }
~~~

以下为 [index.rs](../src/index.rs) 与 [host.rs](../src/host.rs) 的调用签名摘要。Result 是 hyper_lsp_core::Result，Path、BTreeMap、Arc 来自 std。具体调用见[三文件测试](../tests/g3_delta.rs)。

~~~rust
// hyper_lsp_core::index::Index
pub fn open(dir: &Path, workspace: &str) -> Result<Self>
pub fn snapshot(&self) -> Result<ReadSnapshot<'_>>
pub fn replace(&mut self, expected: u64, changes: &[Replacement], c: &Cancellation) -> Result<u64>
pub fn limit_bytes(&mut self, limit: u64) -> Result<()>
// index::ReadSnapshot
pub fn get(&self, uri: &str) -> Result<Vec<Fact>>
pub fn symbols(&self, r: &Request, c: &Cancellation) -> Result<Page>

// MemoryHost
pub fn indexed(root: &str, bytes: usize, base: BTreeMap<String, Arc<str>>, db: index::Index) -> Result<Self>
pub fn workspace_symbols(&self, r: &Request, c: &Cancellation) -> Result<Page>
// HostServices，需引入 trait
fn apply(&self, changes: &[Change]) -> Result<Applied>
fn submit(&self, expected: u64, changes: &[Replacement], cancel: &Cancellation) -> Result<u64>
fn revision(&self) -> u64
fn read(&self, session: &str, uri: &str) -> Result<Snapshot>
fn reserve(&self, bytes: usize) -> Result<Lease>
~~~

**选一条写入路径。** 验证时使用 MemoryHost::indexed。传入以 / 结尾的授权根 URI、已有基础文本和 Index。保留具体宿主引用，workspace_symbols 不在 dyn HostServices 上。MemoryHost::new 未绑定索引，默认 submit 不可用。生产 Desktop 若已有自己的 VFS，建议在其宿主内部持有 Index，直接实现逻辑提交和读取，避免再常驻一份全目录文本。Index 本身不做 URI 授权、会话隔离或事件转发。由宿主限制输入、输出与真实根，并绑定同一套 revision。不要同时用外部 replace 和 MemoryHost::submit 写同一库。

## 最短接入顺序

1. **首建或恢复**　从现有清单或可信检查点开始，基于授权路径、内容指纹、Provider 和配置版本决定失效集合。Fact::File { digest, complete } 由调用方提交。Core 不比较指纹、不检查逐文件 CAS。基础 Snapshot.version 默认 1，不能用作保存代次。只在初建、丢事件、切根或无法证明清单连续时校准。旧派生表版本失配可能在打开时全库重建。
2. **局部失效**　复用 Desktop 单一 watcher，在节流前保留路径和旧路径，合并到每 URI 一份最终状态。MemoryHost 上只调用一次 apply。已确认的保存和新建都用 Change::Saved，删除用 Deleted，改名用 Renamed。实际基础变更会原子失效旧记录并推进 revision，保存和新建待重建时为 partial，删除无需再交空批。重复同内容通知不推进。Applied 只有 revision 和 pending，不能用订阅回调还原路径。避免同一变更被各语言重复 apply。
3. **提取并发布**　使用该次已确认的磁盘文本，不能从带覆盖的会话 read 取草稿落盘。每个 URI 聚合所有提供者的 File、Symbol、Edge、Route、Extension，再一次性 submit(applied.revision, &batch, &cancel)。成功返回新 revision，调用者更新查询版本。保存失效与提交是两次事务。提交失败保留失效后的待处理状态。expected 冲突要重核内容、环境和依赖后再排队，不能换成最新 revision 盲重试。单写者为多个批次串行推进，旧请求和旧游标全部废弃。
4. **自有宿主等价做法**　取 db.snapshot()?.revision 后释放读事务。已得到新事实时可单次 db.replace(expected, &batch, &cancel)。若解析未完，先用仅含 complete=false 的 File 占位，再用整文件事实替换。空 facts 表示删除，已分析但没有符号应保留 complete=true 的 File。改名用旧 URI 删除与新 URI 替换同批。空批也会推进 revision，先去重。每次写事务只允许一个同名 URI，不能让不同 Provider 相互覆盖。
5. **查符号**　使用 Operation::WorkspaceSymbol、query、当前 workspace_id/session_id/revision，首请求 cursor=None，limit 默认 50，合法 1–200。调用具体宿主 workspace_symbols 或固定读快照 symbols。下一页只换 request_id 并传回 next_cursor，其他条件保持一致。Error::Stale 从首页重查。旧读事务仍能读旧版本，返回 UI 前必须再对照当前状态。按需翻页，限制在途请求和总页数。达到预算只显示已知候选及未完成提示，不能当作枚举完成。
6. **会话与交付**　MemoryHost::workspace_symbols 在 SQL 分页后过滤本会话有差异的覆盖，并标 partial，不会加入新草稿符号。空页仍可能有后页。只读快照 symbols 完全不处理覆盖。Desktop 按会话维护编辑、新建、关闭和删除的 URI 集，屏蔽受影响的磁盘结果，再合并该会话的实时提取结果。保存确认后按当前文档状态决定是否撤销覆盖。Edit/Close 不推进磁盘 revision。宿主还需用本地编辑代次和根配置身份保护请求、分页、缓存及 UI 提交，变化丢弃重查。详见[G1 交付竞态](g0-g1-decisions.md)。

## 成本及不能省掉的工作

- 每文件整组替换。Fact::Symbol 仅当 item.uri 等于 Replacement.uri 才进入符号表。按小写名称子串匹配，精确名称优先，文件名不参与召回。每页使用 instr、排序及 LIMIT + 1 / OFFSET。可能遍历全部 N 个符号名，宽匹配排序和深页重复工作，不能承诺 O(limit) 或固定时间取消。仅在取出的命中行解析对应 JSON，查询无需打开源码。MemoryHost 查询持读锁和索引互斥，写入会等待。对高频输入去抖、取消旧查询，避免为确认一个名称同步拉完所有页。
- 反向依赖以 Edge.target 精确等于被替换 URI 为条件，递归移除引用方整文件事实，包括未在本批重交的记录。只传符号 ID 不触发 URI 失效。最坏闭包可达全项目。Core 不返回受影响路径清单，Desktop 或语言适配层要在旧边被删除前保存依赖映射，重建完整闭包。无可靠关系时按模块或 crate 保守重建。分批循环依赖可能相互失效，强连通组应同批。不要把文件分片大小当成语义边界。
- 内存宿主保留 base，apply 会复制覆盖层映射。reserve 或 Budget::reserve 需调用方显式持有租约，覆盖任务、事实缓冲和缓存。SQLite、字符串分配、SQL 排序及全量文本不由该数字硬限制。默认 100 MB 是主库页限制，不是内存上限。按需打开、限制批次、短读事务、空闲关闭和释放，另测整树 PWS。不能据 Core 单测推算 Desktop 空闲 5 MB。
- **完整性陷阱**　临时探针在 base 有两个文件、空库 revision 0 时实际得到 Ok、complete=true、0 项。Core 只知道已登记的 incomplete，未提交的 URI 不会自动进入清单。宿主应先登记待建文件，或维护分范围的覆盖状态，直到初建、依赖失效和覆盖合并完成。缺损影响本查询时返回 partial、complete=false 和非空 reason。next_cursor 与完整度独立。全局缺损不自动否定可单独证明的局部定义。
- 无 Cargo.toml 的合成 Rust 0 命中须单列。合法 257 文件 crate 拆成 256+1 后丢失 lib.rs 到 tail.rs 的上下文，SQLite 不会补出 Crossing。先以完整 crate 或带模块图的上下文提取，再按 URI 写符号事实。无法证明成员关系时保留 partial。符号候选不是语义定义，跳转仍由语言 Provider 在当前上下文重新查询 definition，经 collect 和 Page::direct 校验。不要用符号名唯一代替定义证明。

## 是否需要公共接口

本轮不需要改 H1。现有事实提交可解决已知路径的增量存取，但 LanguageProvider 没有通用的逐文件事实提取方法，HostServices 也不暴露通用索引读快照。仅有查询返回的 Item 无法还原完整签名、模块和依赖闭包。先由语言适配层交付现有 Replacement，由 Desktop 持有宿主侧索引。若强制只经 dyn LanguageProvider 获取事实，才需另行评审可选的受限提取能力。兼容验证应保留旧 Provider 的只读查询路径，对相同 crate 比对整组与增量事实，删除、取消、旧代次和缺损均不得产生错误直达。此处没有新增公共类型、签名或数据库。

## 小样例验收

Windows 本地单编译任务。Core 的 src、Cargo.toml、Cargo.lock 与锁定 SHA 相同。测试用人工构造的三个文件和预提取符号，不调用语言引擎、不遍历工程。

~~~powershell
cargo fmt --all -- --check
cargo clippy -j 1 --locked --offline --features sqlite --test g3_delta -- -D warnings
cargo test -j 1 --offline --locked --features sqlite --test g3_delta --test index -q
~~~

格式、Clippy 通过。增量用例 1/1 和既有索引 11/11 通过。覆盖异名召回、两页、旧游标及旧提交拒绝、保存后符号换行、删除和新增、覆盖遮蔽、跨根拒绝及重开。未构建 Desktop、未跑压力或重测 G3。下一轮 Desktop 可记录单次保存的清单枚举次数、实际读取 URI、重解析集合、事务与 UI 延迟，分别对照异名查询和合法 crate 反例。
