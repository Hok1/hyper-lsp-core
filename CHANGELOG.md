# API 变更记录

## 0.1.0 开发版

- 首次实现 H1 草案 Rust 接口。[公共类型与 LanguageProvider](src/lib.rs)、[HostServices 与逻辑记录](src/host.rs)、[假 Provider](src/conformance.rs)。包名 hyper-lsp-core，导入路径 hyper_lsp_core。
- 首次提交 d1cb251 供追溯。后续同版本增加交付检查、引用计数、只读授权、事件合批、受限队列和可选 sqlite、parser、cli 功能。接入请使用交接回执的完整 SHA。
- 保持 docs/contract.md 与 docs/fixtures.json 不变。Rust 接口尚未冻结。Page 的 items 当前只承载导航项，Route 独立传递。hover、路由查询及候选扩展的完整适配待联调。不得把开发版类型当作稳定 ABI。
- 未使用旧版缓存格式。首版 SQLite 使用 index-v1.sqlite，未知版本拒绝读取。未发布 crate 或标签。
