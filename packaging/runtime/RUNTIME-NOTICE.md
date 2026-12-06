# 内置协议端运行时（第三方）

RustQQ 安装包/便携包在 `runtime/` 下携带两个**未修改**的第三方发行包，外置模式首次启动时解压到
`%LOCALAPPDATA%\RustQQ\runtime`。RustQQ 不修改其二进制，只生成账号对应的 WebUI / OneBot 配置。

| 组件 | 版本 | 来源 | SHA-256 |
| --- | --- | --- | --- |
| NapCat（Windows Node 包） | 4.18.41 | `Applepinea/NapCatQQ` 的 `v4.18.41-NapCat.Shell.Windows.Node.zip`（上游 `NapNeko/NapCatQQ` 的 Release 已下架，社区备份仓库 `VanillaNahida/NapCatQQ` 未附带构建产物） | `51fbb10e7bcd56b0c2a6de86c37811e7518330e48a137ac689ab1e4d8627d3f0` |
| SnowLuma | 2.4.2 | `TomyJan/SnowLuma` 备份仓库的 `SnowLuma-v2.4.2-win-x64.zip` | `0912926c5e73260f35b000278a8658493fc9452f36782c32fa86f0e825bad81a` |

用户指定的备份地址：

- SnowLuma：<https://github.com/TomyJan/SnowLuma>
- NapCat：<https://github.com/VanillaNahida/NapCatQQ>

两个压缩包内各自带有上游的 LICENSE / EULA / PRIVACY 文档，随包原样分发。NapCat 与 SnowLuma
的版权、许可和免责声明归各自作者所有；RustQQ 与它们没有隶属关系。

重新获取：

```powershell
powershell -File packaging\runtime\fetch-runtimes.ps1
```
