# TK试题题库官网

官网地址：<https://tktiku.cn/>。`www.tktiku.cn` 跳转至主域名，沿用现有阿里云 ECS。

## 本地开发

在桌面项目根目录运行：

```powershell
pnpm website:dev
pnpm website:build
```

开发地址为 `http://127.0.0.1:4178/`，发布文件位于 `website/dist/`。官网复用项目已经安装的 Vite，不加载桌面程序、不调用 Tauri，也不要求新增运行时服务。

- `index.html`：产品介绍、操作示意、功能、使用流程、下载及 FAQ。
- `styles.css`：响应式样式，包含桌面、平板、手机及减少动画偏好。
- `main.js`：从同源 `/updates/latest.json` 更新下载入口与版本信息；失败时保留已验证的版本化下载链接。
- `public/`：项目现有品牌图片、favicon、robots.txt、sitemap.xml。
- `deploy/`：独立 Nginx 配置和保留历史版本的发布脚本。
- `admin/`：网页管理端前端源码，通过 `admin:build` 单独构建；官网构建不包含管理页。它依赖本仓库未包含的配套 Rust 服务端，不能单独作为可用管理系统部署。

## 维护内容

`images/` 中的题库、解析与批量选题截图使用示例数据。学员端配图用于展示发布后的练习流程。官网构建由 Vite 处理这些资源，管理后台单独构建。

管理前端向同源 `GET /admin-api/v1/users` 查询账号。支持统计的服务在 `status_counts` 中返回匹配搜索词的各状态总数，默认按用户名和编号排序。按名额和到期日排序使用 `seats_asc`、`seats_desc`、`ends_asc` 或 `ends_desc`。旧服务未提供统计时，页面保留搜索、状态筛选与分页。

官网使用项目既有 Logo，不包含外部字体、分析脚本、注册表单或虚构的用户数量、客户评价、价格。操作示意使用公开示例题，并标明“功能示意 · 示例数据”。

更新功能说明时，以客户端当前实现和最新发布记录为准。v0.1.85 起桌面端免费离线使用，旧授权与题库云同步已经退役。小程序、管理端和独立云服务属于可选在线功能，公开仓库只包含桌面接入代码和管理端前端源码。

构建时，Vite 从根目录的 `package.json` 读取版本并生成静态下载链接。部署前请确认对应的安装包已可下载。页面加载后会核对同源更新清单中的版本和官方安装包地址，再更新下载按钮。发布日期来自清单。禁用 JavaScript 或清单不可用时，页面保留静态链接。

## 部署

部署步骤与配置示例见 [官网部署说明](../docs/website-deployment.md)。只打包 `dist` 和 `deploy`：

```powershell
pnpm website:build
tar -czf .codex-tmp/tktiku-site-release.tar.gz -C website dist deploy
```

不要上传整个桌面工程，或把数据目录、安装签名私钥、服务器密钥放入公开目录。
