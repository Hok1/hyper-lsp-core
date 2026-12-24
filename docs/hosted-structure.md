# Q68–70 兼容性与迁移决策

基线 c3364269ae39f4f2d31e91491e23af947de7364d。Desktop 66db28ce 的平面结构用 Item.range 定位名称，detail 可能是 Brand，symbolId 和 parentSymbolId 可以为空。

最小反例为同一个 Brand 的 deleteBrand(Long) 和 deleteBrand(List<Long>)。仅有两个同名选区无法推出结束大括号、参数类型或两个方法之间的空行属于谁。两份不同文档还可能在相同选区各声明一个同名方法，不能据此构造 override。若把 Item.range 换成整段，旧的定义跳转就会选中方法体。若给 Item 增加字段，既有 Rust 字面量即使字段类型是 Option 也无法编译。

因此只新增嵌入式可选接口，复用 H1 的 Document、Range、Status、Confidence 和取消令牌。旧 LanguageProvider、Item、Page、JSON、stdio 与 CLI 保持原样。不增加 Operation 变体。没有扩展时保持旧列表，禁用依赖完整范围及语义关系的功能。先验证 Core 默认回退，再由各语言基于同一提交实现各自可证明的能力，最后 Desktop 按能力切换，旧入口保留作回滚。
