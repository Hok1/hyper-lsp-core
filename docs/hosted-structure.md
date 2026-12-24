# Q68–70 兼容性与迁移决策

基线 c3364269ae39f4f2d31e91491e23af947de7364d。Desktop 66db28ce 的平面结构用 Item.range 定位名称，detail 可能是 Brand，symbolId 和 parentSymbolId 可以为空。

最小反例为同一个 Brand 的 deleteBrand(Long) 和 deleteBrand(List<Long>)。仅有两个同名选区无法推出结束大括号、参数类型或两个方法之间的空行属于谁。两份不同文档还可能在相同选区各声明一个同名方法，不能据此构造 override。若把 Item.range 换成整段，旧的定义跳转就会选中方法体。若给 Item 增加字段，既有 Rust 字面量即使字段类型是 Option 也无法编译。

因此只新增嵌入式可选接口，复用 H1 的 Document、Range、Status、Confidence 和取消令牌。旧 LanguageProvider、Item、Page、JSON、stdio 与 CLI 保持原样。不增加 Operation 变体。没有扩展时保持旧列表，禁用依赖完整范围及语义关系的功能。先验证 Core 默认回退，再由各语言基于同一提交实现各自可证明的能力，最后 Desktop 按能力切换，旧入口保留作回滚。

## 交付回执

**统一代码 SHA** 为 `ac5c76afda7f66d0abe32e25f8e9d35a874f4aac`，本地 main。未推送，不能从远端 git rev 获取。协调方可从本地 Core 仓对这个 SHA 做 git archive，向所有语言和 Desktop 提供同一只读源码目录，在各自验证工程集中覆盖依赖来源。检查最终依赖图只有一份 Core，避免将旧 rev 的 Handle 与新路径的 Hosted 混用。现有共同依赖配置未被本轮修改。无新增 feature 或第三方依赖。

[实际类型与签名](../src/hosted.rs) · [可运行的 Provider 和调用端样例](../tests/hosted.rs)。代码 SHA 包含源文件、测试和最小反例，本回执在后续文档提交。此扩展只在进程内使用，没有新增 H1 JSON、标准 LSP 或 CLI 操作。

### 语言侧

在现有具体 Provider 上独立实现 `hyper_lsp_core::hosted::HostedProvider`。不要修改原 LanguageProvider 或尝试从 dyn LanguageProvider 自动恢复另一 trait。构造时显式提供同一实例的扩展引用，未接入时传 None。可逐项实现，默认方法返回 Err(Status::Unsupported)。

~~~rust
fn structure(&self, h: &Handle, q: &HostedQuery, c: &Cancellation)
    -> HostedResult<Declaration>
fn relations(&self, h: &Handle, q: &HostedQuery, c: &Cancellation)
    -> HostedResult<Relation>
~~~

- q.scope() 包含 workspace_id、session_id、revision、generation、document、visible、limit。q.cursor() 是该 Provider 上页给出的不透明续页令牌。每页最多 1–200 条中的指定 limit，稳定排序，先限制提取和分配再返回。Core 校验页大小，不能限制回调内部预先分配或强行终止不合作的解析。回调检查取消、服从宿主预算。
- 返回 Ok(Batch::complete(items)) 表示单页完整。多页或部分结果返回 Ok(Batch { items, next_cursor, partial_reason })。无下一页用 None。缺损原因必须是非空文本，覆盖不完整时不能用空完整集合冒充无关系。Err 只承载 Unsupported、Cancelled、Stale、BudgetExceeded 或 Error。下一页继承先前缺损。提供者应确保游标前进，Core 拒绝空串和直接重复的令牌。
- Q69/Q70 的 Declaration 作用域为请求的同一 Document。range 包括声明与方法体，selection 仅名称，均为零基 UTF-16 左闭右开。visible 为 Some 时返回整段与窗口相交的声明，保留包围光标的父级。symbol_id 应由工作区、模块、限定名、种类、签名构成稳定身份，不使用行号或短名。parent_id 指向同文档直接父声明。跨页允许父项暂缺，消费方合并时检查跨页重复、环、父项缺失及范围包含。Core 校验单页身份非空、唯一和页内父子范围，无法从字符串证明语言身份。
- signature 是可显示的签名。parameter_types 为 None 表示未知或不适用，Some(vec![]) 表示已知无参数，内部 None 表示该位置类型未知。return_type 未知时 None，已知 void 可显式返回。无法确定父项时保留缺损说明。用 Declaration::contains 判断位置后沿 parent_id 回溯。方法间空行不能归到上一方法。
- Q68 的 Relation.source 固定为当前文档的声明，selection 与可见窗口相交。target 是对端。两个 Endpoint 都含 document（URI、版本）、selection、symbol_id。每条边带 confidence。类到接口用 Implements，接口到实现用 ImplementedBy，覆写者到被覆写方法用 Override，反向用 OverriddenBy。只按语言可证关系返回，不用同名匹配。每个窗口每页只调用一次 relations。Core 按不同目标 URI 分组读取受限的会话快照校验版本与选区。未授权、陈旧、超界、跨操作续页将拒绝整页，不逐行请求定义。只支持工作区内可读端点。

### Desktop 接入

~~~rust
use hyper_lsp_core::{Cancellation, Document, Handle, Range};
use hyper_lsp_core::hosted::{Hosted, HostedProvider};

fn window(h: &Handle, ext: Option<&dyn HostedProvider>, session: &str,
          epoch: &(dyn Fn() -> u64 + Sync), doc: Document, visible: Range,
          cancel: &Cancellation) {
    let view = Hosted::new(h, session, epoch, ext);
    let q = view.query("window-1", doc, Some(visible), 50);
    let page = view.relations(&q, cancel);
    if !view.is_current(page.query(), cancel) { return; }
    if let Some(next) = page.next_query("window-2") {
        let _second = view.relations(&next, cancel);
    }
}
~~~

正式请求每次分配新的唯一 ID。结构入口为 view.structure(&q, cancel)，全文件时传 visible=None。两种入口分别返回 StructurePage 和 RelationPage，读取 status、items、reason、complete 和 has_more()。翻页须保持同一 Hosted 实例，可在同一个宿主任务内按需拉取并限制总页数。新建视图即失效，不能把内部 token 当跨进程游标。无扩展或单项 Unsupported 时沿用 Ctrl+F12 旧列表，隐藏无证据的层级和箭头。Partial 显示原因，推断关系标为候选。不要改用旧 detail 推断签名。

epoch 必须由宿主在会话编辑、依赖或目标草稿变化、关闭重开、切根、配置变化及撤权时单调推进。测试中的常数仅适用于静态样本。提交 UI 前在同一串行提交序列中同时检查当前请求 ID、视图是否仍活动和 is_current。该方法是复核，不持有跨 UI 的原子锁，也不能代替宿主登记编辑。不能提供可靠代次时不要启用可能陈旧的快捷跳转。

### 低资源验收

~~~powershell
cargo fmt --all -- --check
cargo clippy -j 1 --locked --offline --no-default-features --test hosted --test h1 --test query_coverage -- -D warnings
cargo test -j 1 --locked --offline --no-default-features --test hosted --test h1 --test query_coverage -q
~~~

Windows 本地通过，hosted 9/9、H1 8/8、单次覆盖 5/5。包含默认回退、同名嵌套、跨行重载、方法体和空行、两个实现与四种方向、同名无关项、跨宿主和跨会话拒绝、版本、取消、代次变化、Partial 和续页。样例为人工标注的小型 Provider，不证明真实语义提取、真实 Desktop 联调或大文件性能。本轮未运行重型编译、压力、打包或远端 CI。
