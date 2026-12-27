# WireHub 文件去留审查

按本次修改前 Git 跟踪的 151 个文件清点。依据为模块引用、调用点、构建输入、公开契约和测试职责。未跟踪的数据库、密钥、依赖及构建产物不在范围内。保留表示存在明确消费者或独立职责，不代表已逐行证明没有死代码。

- 刷新链路为 useWireHub → configApi.get → /api/config → Management → Store.configuration。节点实时统计仍需 /api/peers，设置刷新保留已有 /api/setup 验收契约。
- 写入链路为 HTTP → Management → KernelHandle.apply_change → Store 事务 → 内核快照确认。单组 ACL 与批量策略共用 set_policy。转发创建和更新共用 save_forward，更新必须携带版本。
- 数据包处理为 runtime → WireGuard 会话 → packet 与 dataplane → 会话发送。该路径无须引入管理层或 SQLite。
- 外部路由即使前端不再使用也保留，移除前需核实第三方客户端。生成文件与源码的重复由生成命令和契约比对控制。

## 构建、发布与说明

| 文件 | 结论 | 依据 |
|---|---|---|
| `.cargo/audit.toml` | 保留 | 审计例外有依赖版本退出条件，升级时复查 |
| `.dockerignore` | 精简或调整 | 统一 Docker 构建上下文过滤，排除本地密钥及缓存 |
| `.github/actions/setup-frontend/action.yml` | 保留 | 两个 CI 任务复用 Node 与 pnpm 安装 |
| `.github/workflows/integration.yml` | 保留 | 合并前构建、契约和互操作验证 |
| `.github/workflows/release.yml` | 保留 | 打包和发布权限与普通 CI 分开 |
| `.gitignore` | 保留 | 工作区产物和本地状态过滤 |
| `CHANGELOG.md` | 保留 | 发布说明提取源 |
| `Cargo.lock` | 保留 | 锁定 Rust 依赖 |
| `Cargo.toml` | 保留 | 二进制依赖和构建元数据 |
| `LICENSE` | 保留 | 分发许可 |
| `README.md` | 保留 | 部署和接口使用入口 |
| `assets/overview.png` | 保留 | README 直接引用 |
| `build.rs` | 保留 | 注入构建标识，支持无 Git 的镜像构建 |
| `docker/Dockerfile` | 保留 | 构建前端并嵌入 Rust 镜像 |
| `docker/Dockerfile.dockerignore` | 已并入 | 规则合入根 .dockerignore，避免专用文件覆盖根规则 |

## 前端

| 文件 | 结论 | 依据 |
|---|---|---|
| `frontend/README.md` | 保留 | 独立开发与浏览器测试说明 |
| `frontend/index.html` | 保留 | Vite 的 DOM 宿主与入口 |
| `frontend/package.json` | 保留 | 构建命令和直接依赖 |
| `frontend/pnpm-lock.yaml` | 保留 | 可重复安装 |
| `frontend/pnpm-workspace.yaml` | 保留 | 依赖构建策略与 Docker COPY 输入 |
| `frontend/src/App.tsx` | 精简或调整 | 页面与弹窗装配，去掉转发独立重试属性 |
| `frontend/src/api/client.ts` | 精简或调整 | 认证和请求错误处理，去掉重复列表请求 |
| `frontend/src/api/schema.d.ts` | 保留 | 生成类型供编辑器和独立 tsc 使用，由 OpenAPI 更新 |
| `frontend/src/clipboard.ts` | 保留 | 节点页与交付弹窗共享 HTTP 复制降级 |
| `frontend/src/components/Dialog.tsx` | 保留 | 多个弹窗共享焦点与关闭行为 |
| `frontend/src/components/PeerQRCode.tsx` | 已并入 | 仅交付弹窗使用，错误边界和 SVG 并入 ProvisionDialog |
| `frontend/src/components/TrafficChart.tsx` | 保留 | 采样数据的绘制与交互 |
| `frontend/src/components/forwards/ForwardDialog.tsx` | 保留 | 创建和编辑共用表单，编辑需版本检查 |
| `frontend/src/components/groups/graph.ts` | 精简或调整 | 图布局、规则差异和冲突重放独立于 React |
| `frontend/src/components/layout/AppShell.tsx` | 保留 | 导航与全局刷新错误重试 |
| `frontend/src/components/modals/CreateDialog.tsx` | 保留 | 节点与分组共用创建流程 |
| `frontend/src/components/modals/ProvisionDialog.tsx` | 精简或调整 | 一次性配置、二维码和保留确认同生命周期 |
| `frontend/src/components/peers/PeerTraffic.tsx` | 精简或调整 | 概览和节点页共享两个展示模式，去掉无消费者的再导出 |
| `frontend/src/hooks/useWireHub.ts` | 精简或调整 | 会话与并发写入协调，转发改读配置快照 |
| `frontend/src/main.tsx` | 保留 | 挂载 React 和全局样式 |
| `frontend/src/pages/ForwardsPage.tsx` | 精简或调整 | 转发列表与操作，删除重复错误面板 |
| `frontend/src/pages/GroupsPage.tsx` | 保留 | 图编辑交互与选择状态 |
| `frontend/src/pages/LoginPage.tsx` | 保留 | 令牌输入与登录反馈 |
| `frontend/src/pages/OverviewPage.tsx` | 保留 | 摘要指标和流量图装配 |
| `frontend/src/pages/PeersPage.tsx` | 保留 | 节点操作、搜索和重命名 |
| `frontend/src/pages/SettingsPage.tsx` | 保留 | 已配置网络的可变默认值 |
| `frontend/src/pages/SetupPage.tsx` | 保留 | 首次初始化包含固定子网，与设置修改语义不同 |
| `frontend/src/styles.css` | 保留 | 全局布局和响应式规则，动态类名需渲染确认 |
| `frontend/src/types.ts` | 精简或调整 | 跨页面数据、校验和格式化，隐藏内部类型与函数 |
| `frontend/src/usePolling.ts` | 保留 | 可见性、网络状态和调度 |
| `frontend/src/useTraffic.ts` | 精简或调整 | 计数器差分与采样窗口，样本类型仅内部使用 |
| `frontend/tests/ui.mjs` | 精简或调整 | 竞态与交付测试改为拦截配置读取，禁止重复读列表 |
| `frontend/tests/visual.mjs` | 精简或调整 | 错误场景改由配置请求失败触发 |
| `frontend/tsconfig.app.json` | 保留 | 浏览器环境类型检查 |
| `frontend/tsconfig.json` | 保留 | tsc -b 项目引用入口 |
| `frontend/tsconfig.node.json` | 保留 | 单独检查 Vite 的非 DOM 环境 |
| `frontend/vite.config.ts` | 保留 | React 插件和开发代理 |

## 契约与工具

| 文件 | 结论 | 依据 |
|---|---|---|
| `openapi.json` | 保留 | 对外接口、CI 比对和前端类型生成共用 |
| `scripts/check-release.py` | 保留 | 发布元数据一致性检查 |
| `scripts/release-notes.py` | 保留 | 按版本抽取发布说明 |
| `scripts/state-backup.py` | 保留 | 独立离线备份、验证与恢复入口 |

## HTTP

| 文件 | 结论 | 依据 |
|---|---|---|
| `src/api/configuration.rs` | 精简或调整 | 配置读取、策略与版本头共用 |
| `src/api/dto.rs` | 保留 | 提取请求和序列化响应，不暴露存储内部字段 |
| `src/api/error.rs` | 精简或调整 | 统一管理错误到 HTTP 状态和错误码的映射 |
| `src/api/forwards.rs` | 精简或调整 | 保留公开 GET，创建与更新共用管理写入 |
| `src/api/groups.rs` | 精简或调整 | 兼容单组 ACL 与版本响应 |
| `src/api/mod.rs` | 精简或调整 | 路由、鉴权、探针与缓存策略 |
| `src/api/openapi.rs` | 保留 | 根据处理器生成接口文档 |
| `src/api/peers.rs` | 精简或调整 | 节点状态与交付响应 |
| `src/api/settings.rs` | 保留 | 初始化、设置更新的错误语义不同 |
| `src/api/static_assets.rs` | 保留 | 静态资源缓存和 SPA 回退独立于 API |
| `src/api/tests/access.rs` | 保留 | 认证与探针边界 |
| `src/api/tests/admission.rs` | 保留 | 队列满、取消和写入顺序 |
| `src/api/tests/inventory.rs` | 保留 | 资源增删改和版本约束 |
| `src/api/tests/mod.rs` | 保留 | 共享测试状态及激活确认夹具 |
| `src/api/tests/policy.rs` | 保留 | 批量策略与缓存头 |
| `src/api/tests/provisioning.rs` | 保留 | 交付失败清理和凭据响应 |

## 网络内核

| 文件 | 结论 | 依据 |
|---|---|---|
| `src/kernel/README.md` | 保留 | 内核依赖与热路径边界说明 |
| `src/kernel/benchmark.rs` | 保留 | 性能基线脚本单独调用 |
| `src/kernel/dataplane/flows.rs` | 保留 | 双向流、预留和提交 |
| `src/kernel/dataplane/mod.rs` | 保留 | 同步路由与交付决策 |
| `src/kernel/dataplane/pending.rs` | 保留 | 有界重试队列和超时 |
| `src/kernel/dataplane/snapshot.rs` | 保留 | 把配置编译为路由与权限索引 |
| `src/kernel/dataplane/tcp.rs` | 保留 | TCP 阶段和超时规则 |
| `src/kernel/dataplane/tests/delivery.rs` | 保留 | 重试交付和失败撤销 |
| `src/kernel/dataplane/tests/flow_capacity.rs` | 保留 | 容量及预留去重 |
| `src/kernel/dataplane/tests/flow_expiry.rs` | 保留 | 流过期与关闭宽限 |
| `src/kernel/dataplane/tests/flow_handshake.rs` | 保留 | 握手状态与初始超时 |
| `src/kernel/dataplane/tests/flow_tracking.rs` | 保留 | 回包关联与流跟踪 |
| `src/kernel/dataplane/tests/flows.rs` | 保留 | 四个流测试子模块共享构包与预留夹具 |
| `src/kernel/dataplane/tests/forwarding.rs` | 保留 | 转发变更和来源校验 |
| `src/kernel/dataplane/tests/mod.rs` | 保留 | 数据面路由测试夹具 |
| `src/kernel/dataplane/tests/pending_queue.rs` | 保留 | 队列重试与包所有权 |
| `src/kernel/dataplane/tests/snapshot.rs` | 保留 | 编译快照约束 |
| `src/kernel/hash.rs` | 保留 | 内核专用散列表，替换前需性能对照 |
| `src/kernel/mod.rs` | 精简或调整 | 内核对外类型和入口，复用激活结果 |
| `src/kernel/packet/checksum.rs` | 保留 | 重写报文的校验和计算 |
| `src/kernel/packet/mod.rs` | 保留 | 协议解析与报文重写 |
| `src/kernel/packet/tests.rs` | 保留 | 畸形报文及重写正确性 |
| `src/kernel/runtime/control.rs` | 保留 | 写入准入与激活确认 |
| `src/kernel/runtime/mod.rs` | 精简或调整 | UDP 循环和快照安装 |
| `src/kernel/runtime/tests/authentication.rs` | 保留 | 握手认证和限速 |
| `src/kernel/runtime/tests/control.rs` | 保留 | 控制命令与确认 |
| `src/kernel/runtime/tests/direct.rs` | 保留 | 直连与策略更新 |
| `src/kernel/runtime/tests/forwarding.rs` | 保留 | 隧道内转发往返 |
| `src/kernel/runtime/tests/hooks.rs` | 保留 | 仅测试使用的确定性调度控制 |
| `src/kernel/runtime/tests/lifecycle.rs` | 保留 | 初始化与停止 |
| `src/kernel/runtime/tests/mod.rs` | 保留 | 共享运行时和隧道测试夹具 |
| `src/kernel/runtime/tests/pending.rs` | 保留 | 未交付包与会话变化 |
| `src/kernel/runtime/tests/reload.rs` | 精简或调整 | 损坏快照恢复，显式区分外部编辑与事务回滚 |
| `src/kernel/runtime/tests/statistics.rs` | 保留 | 计数器继承和发布 |
| `src/kernel/runtime/tests/wireguard.rs` | 保留 | 会话身份与端点 |
| `src/kernel/runtime/wireguard.rs` | 保留 | WireGuard 会话和索引管理 |
| `src/kernel/test_support.rs` | 保留 | 包、数据面、运行时共用测试构造器 |

## 入口、管理与模型

| 文件 | 结论 | 依据 |
|---|---|---|
| `src/main.rs` | 保留 | CLI 分派与参数检查 |
| `src/management/error.rs` | 保留 | 写入与激活错误的领域映射 |
| `src/management/forwards.rs` | 已并入 | 协议和端口转换归模型，创建与编辑归管理层同一写入方法 |
| `src/management/mod.rs` | 精简或调整 | 协调内核准入和持久化，去掉策略结果副本 |
| `src/management/provision.rs` | 精简或调整 | 密钥交付和取消清理，渲染只接收所需公钥 |
| `src/management/tests.rs` | 保留 | 验证写入被拒与提交未确认的区别 |
| `src/model/forward.rs` | 精简或调整 | 转发权限序列化及输入转换 |
| `src/model/mod.rs` | 保留 | 跨层数据类型，运行快照与公开配置分离 |
| `src/model/network.rs` | 保留 | 地址池与网络设置校验 |
| `src/startup/hub_key.rs` | 保留 | 密钥文件的安全发布与绑定 |
| `src/startup/mod.rs` | 保留 | 启动顺序和服务监督 |
| `src/startup/tests/hub_key.rs` | 保留 | 密钥文件故障与恢复 |
| `src/startup/tests/mod.rs` | 保留 | 服务退出与信号处理 |

## 持久化

| 文件 | 结论 | 依据 |
|---|---|---|
| `src/storage/error.rs` | 保留 | SQLite 约束与业务写入错误归类 |
| `src/storage/forwards.rs` | 保留 | 创建和更新保留不同前置条件 |
| `src/storage/groups.rs` | 精简或调整 | 分组引用与策略事务，删除测试专用 SQL |
| `src/storage/identity.rs` | 保留 | 身份绑定与首次引导事务 |
| `src/storage/instance_lock.rs` | 保留 | 数据库路径及跨进程锁 |
| `src/storage/mod.rs` | 保留 | 连接、事务、版本和引用校验 |
| `src/storage/peers.rs` | 保留 | 分配地址、交付日志与可见性 |
| `src/storage/schema.rs` | 保留 | 建库、迁移和结构校验 |
| `src/storage/settings.rs` | 保留 | 首次配置及后续设置持久化 |
| `src/storage/snapshot.rs` | 保留 | 运行态含密钥，公开配置只读可见节点，两者不能直接共用返回值 |
| `src/storage/tests/concurrency.rs` | 精简或调整 | 分辨版本冲突与无效引用 |
| `src/storage/tests/inventory.rs` | 保留 | 库存、分配和引用完整性 |
| `src/storage/tests/locking.rs` | 保留 | 多实例锁和路径别名 |
| `src/storage/tests/migrations.rs` | 保留 | 历史数据升级 |
| `src/storage/tests/mod.rs` | 精简或调整 | 共享夹具，ACL 调用生产策略事务 |
| `src/storage/tests/policy.rs` | 保留 | 批量策略原子性 |
| `src/storage/tests/validation.rs` | 保留 | 结构及非法数据拒绝 |

## 外部验收

| 文件 | 结论 | 依据 |
|---|---|---|
| `tests/__init__.py` | 保留 | 确保 tests.support 从本项目解析 |
| `tests/kernel/__init__.py` | 保留 | 支持根目录递归 unittest 发现 |
| `tests/kernel/test_interop.py` | 保留 | Linux WireGuard 真实互操作 |
| `tests/linux-kernel/Dockerfile` | 保留 | 隔离内核客户端环境 |
| `tests/linux-kernel/client.py` | 保留 | 网络探针、迁移和双向流量 |
| `tests/ops/__init__.py` | 保留 | 支持根目录递归发现运维测试 |
| `tests/ops/test_operations.py` | 保留 | 独立进程、锁、备份及迁移 |
| `tests/performance.py` | 保留 | 显式触发性能基线 |
| `tests/support.py` | 保留 | 进程启动、HTTP 调用与报告共用 |
| `tests/unit/__init__.py` | 保留 | 支持根目录递归发现单测 |
| `tests/unit/test_kernel_probe.py` | 保留 | 探针自身的超时与完整性 |
| `tests/unit/test_release_notes.py` | 保留 | 发布说明选择及缺失版本 |
