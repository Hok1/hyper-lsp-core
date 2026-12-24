# 单次查询完整性回执

Core 0.1.0，H1 共同基线 `c3364269ae39f4f2d31e91491e23af947de7364d`。本轮仅增加本地测试和回执。Java、Web、Rust 继续锁定此 SHA。参考 Rust 仓 `docs/direct-validation.md` 的“给 Core 维护者”和“H1 覆盖范围”。Rust 的 190/191 是其回执数据，Core 未重跑该语言样本。

## P0 验收

[测试入口](../tests/query_coverage.rs)使用[已有夹具](fixtures.json)和 [H1](contract.md) 公开接口。覆盖率由 Provider 针对当前操作和实际解析路径判断。Core 无法仅凭一页响应证明依赖是否相关。最小正负例使用相同调用位置，独立预期为 Api.java 第 0 行 UTF-16 [21,24)。

|场景|预期|
|---|---|
|Caller 的 run 唯一绑定 Api.run，缺失的 Service 只影响其他分析|定义仍由原版 Page::direct 返回正确 URI 和范围。若因全局缺损一律 partial，测试失败。|
|保持 Caller 不变，仅删除定义路径中的 Api，且无其他可证明目标|Unresolved 要求 partial、complete=false 和非空原因。确认不存在、取消、过期或错误均不能充当本负例。|
|条件未知或未解析导入可能竞争|Competition 接受有原因的 partial，或覆盖候选集合后只返回非空 inferred 列表。不得将唯一 exact 包成分页来躲避检查。已知多个确定定义属于另一个场景。|
|未分析文件可能包含相关引用或工作区符号|IncompleteEnumeration 要求有原因的 partial。即使当前只有一个 exact 也不能直达。|
|同一宿主、会话和 revision 的局部定义与全局搜索|SQLite 用例将 Service 标为不完整，保留 Api.run。真实索引搜索仍 partial，夹具 Provider 的局部定义允许直达。check_pair 还拒绝拿两个不同 revision 的结果拼接。|

### 语言仓复用

复用 [tests/support/query_coverage.rs](../tests/support/query_coverage.rs) 这一份测试辅助文件即可，无需引入第二套 H1、启用 SQLite 或更改生产依赖。该文件仅在本次本地检出中，旧 SHA 不含它。可在并列工作区的语言仓 `tests/query_coverage.rs` 中用以下声明，独立 CI 则将辅助文件作为测试输入放在固定路径并相应调整 path。不要依赖浮动 main。

```rust
#[path = "../../hyper-lsp-core/tests/support/query_coverage.rs"]
pub mod coverage;
use coverage::{check, Expected};
use hyper_lsp_core::{collect, Cancellation, Handle, LanguageProvider, Request};

fn verify(provider: &dyn LanguageProvider, h: &Handle, r: &Request, expected: Expected<'_>) {
    let page = collect(provider, h, r, &Cancellation::default());
    check(r, &page, expected).unwrap();
}
```

各仓以自己的 Provider 和人工标注 URI、范围构造 Expected::Direct。最小工程中独立文件导入不存在的包，验证局部绑定。再将缺失移到实际引用链，验证 Unresolved。对于保留可能目标的竞争链使用 Competition。Java 可用不相关类和同名静态导入，Web 可用独立模块和缺失的再导出，Rust 可用无关依赖和未知 cfg。枚举负例应确保缺损确实影响枚举范围。check_pair 运行期间不要编辑文件。每次请求分配不同 requestId，使用首页。不从实际返回值生成预期。条件候选和全局引用的最小用例测试响应形状，语言语义需在各仓另行验证。

### 实际命令与结果

在本仓根目录运行。Windows x86_64 MSVC，Rust/Cargo 1.97.1，本地依赖已缓存。

```powershell
cargo test --locked --offline --no-default-features --test query_coverage
cargo test --locked --offline --features sqlite --test query_coverage
cargo test --locked --offline --all-features --test query_coverage
cargo fmt --all -- --check
foreach ($flag in '--no-default-features','--all-features') {
    cargo clippy --workspace --all-targets --locked --offline $flag -- -D warnings
    cargo test --workspace --locked --offline $flag -q
}
```

最小配置专项 5/5，SQLite 和完整配置专项各 6/6。全仓最小 23/23，完整 45/45，均为集成测试。格式和 Clippy 通过。独立临时消费工程以 git rev 锁定上述 SHA，使用同一测试入口、serde_json 和 SQLite，离线 6/6。未修改其他仓，未运行三种语言自身的测试、远端 CI 或性能基准。本次没有运行时变更。

## P1 接口评估，暂未实施

|问题|最小失败场景|现有能力与待协调项|
|---|---|---|
|可信目标配置|Windows 上编辑 Linux 目标。条件导入同名，切换 feature、库和测试目标时源码未变。若用运行机器或旧缓存推断，会跳到错误实现。|现有 attach 的只读配置可承载宿主确认的 target triple、实际 cfg、包及目标对应的 features、测试目标和来源。无需改 H1 请求或 trait。需先由宿主和 Rust 约定配置版本、可信来源、未知与已知为空的区别。Rust 求值，Core 不运行项目工具。|
|会话代次|S1 编辑被引用文件 B，A 的版本与磁盘 revision 都不变。只缓存 A 的定义结果会复用旧 B。关闭再打开还可能复用相同文档版本。|当前 list/read 与 Delivery 不提供全会话一致性证明。若要安全跳过重读，需协商可选宿主能力，令牌绑定宿主实例、工作区、配置、会话与覆盖代次。编辑、关闭、释放、重开及基础变化必须失效。不能把磁盘 revision 当作覆盖代次。|
|原子批量读取|先读取旧 A，宿主同时提交新 A、B，再读取新 B，组合结果从未共同存在。|仅循环 read 不保证原子性。可选方案为同一不可变视图列举和批读，或用同一单调代次包围列举、读取和交付前复核。冲突时有界重试或返回 stale。没有代次证明时保持重读，存在竞争且无法证明时降级。不要用默认循环伪装原子批读。|
|宿主并发额度|三个 Provider 各自在多核机加一个解析线程，即使内存租约都成功也可能超过宿主总并发 1。|字节租约不能证明 CPU 配额。现有单工作线程和宿主调度可维持串行。若要跨 Provider 动态并行，需要协商共享调度或可归还的宿主许可，取消、失败、释放均归还。只读配置中的数字不能替代全局许可。|

迁移建议先由 Desktop 确认配置来源和失效责任，Rust 在本地适配层读取可选配置。配置变化按 H1 工作区身份重新绑定，取消旧查询、失效旧游标及语义缓存。未知条件保留候选。随后由 Core 提交并发与快照失败样例和可选扩展设计，先让旧宿主和消费者继续编译，再按能力协商启用。旧路径保留串行与保守降级。只有经过共同评审才考虑公开扩展或升级不兼容版本。本轮没有新增配置键、公开能力、H1 字段或签名。
