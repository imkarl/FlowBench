<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/wordmark-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/wordmark-light.svg" />
    <img alt="FlowBench · 流工台" src="docs/assets/wordmark-dark.svg" width="380" />
  </picture>
</p>

# FlowBench · 流工台

本地优先（Local-First）的多 Agent 自动化研发工作台：按 GitHub 原生 Search Query 发现 Issue、在隔离 Git Worktree 中驱动 `claude` / `codex` / `agy` / `opencode` 四款 Coding Agent CLI 执行 4 阶段流水线、全阶段卡点多方案对比决策、Web 实时流式可视化与随时终端接管会话。

## 快速开始

```bash
# 1. 构建前端生产资产与单二进制守护进程
cd web && pnpm install && pnpm build
cd .. && cargo build --release --workspace

# 2. 环境体检（校验端口、gh 登录态与 4 款 Agent 真实路径）
./target/release/flowbench doctor

# 3. 安装并启动后台开机自启服务（默认监听 http://127.0.0.1:1024）
./target/release/flowbench service install
./target/release/flowbench open
```

## 常用 CLI 命令

```bash
flowbench service install|uninstall|start|stop|restart|status
flowbench service set-port <port>      # 修改监听端口（1024..65535）并平滑生效
flowbench doctor                       # 环境与 Agent 路径体检
flowbench status                       # 查看守护进程与任务进度
flowbench trigger <repo> <issue_num>   # 手动触发指定 Issue
flowbench pause <work_item_id|--all>   # 暂停单个或全部非卡点任务
flowbench resume <work_item_id|--all>  # 恢复单个或全部手动暂停任务
flowbench cancel <work_item_id|--all>  # 取消任务（保留全部记录与恢复命令）
```

## 从飞书表格导入任务

在任务页点击「从表格导入」，粘贴飞书表格或知识库表格的链接，按步骤选择工作表和列、筛选、处理重复与信息不全的问题，确认后批量创建任务。标题带有 `【文档名】` 前缀，任务列表中的「飞书表格」标识可直接打开来源工作表。

是否重复按内容与同一文档的导入记录比对（忽略空格和换行），不看行号：

| 与导入过的问题相比 | 处理 |
| --- | --- |
| 全部内容相同，或问题描述、复现步骤、期望表现都一致 | 跳过 |
| 仅问题描述一致，或仅复现步骤和期望表现一致（两列都不能为空） | 需要确认，默认导入 |
| 多行以上述方式对应同一个任务 | 需要确认，默认只导入最后一行 |

此外，标题与仓库中其他任务相同时也需要确认，由你选择是否导入。

选择列时可以指定「状态列」（默认按表头识别，也可以改选其他列或不回写）。之后 FlowBench 会更新任务所在行的状态：

| 时机 | 仅当前值为 | 改为 |
| --- | --- | --- |
| 任务开始处理 | 待认领、验收未通过 | 开发中 |
| 代码合入默认分支 | 开发中、待认领、验收未通过 | 待验收 |

行号会随表格变动，因此每次修改前都按内容重新找行（忽略空格和换行），前一条规则一行都没命中时才用下一条：

1. 问题描述、复现步骤、期望表现都一致
2. 问题描述一致
3. 复现步骤和期望表现都一致（两列都不能为空）

同一条规则命中多行视为冲突，不会修改。当前值不在上表中、表头变了，或者没有找到对应的行，也不会修改。原因显示在任务详情的来源卡片中，处理后可以重试。除状态列外不会修改文档的其他内容。

访问飞书依赖官方命令行工具 `lark-cli`，回写状态还要求账号有该文档的编辑权限：

```bash
npm install -g @larksuite/cli
lark-cli auth login --scope "sheets:spreadsheet.meta:read sheets:spreadsheet:read sheets:spreadsheet:write_only wiki:node:retrieve wiki:node:read docs:document.media:download"
```

下载截图还要求账号有该文档的导出权限；没有权限时可以不带图片导入。

详细架构请参阅 [docs/architecture.md](docs/architecture.md)。
