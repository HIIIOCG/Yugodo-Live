# 測試模型來源

下載日期：第 1–3 項是 2026-11-22，第 4–11 項是 2026-12-01。這裡的檔案只當作測試輸入，載入器把它們視為不可信任的資料，不會執行其中任何內容。

每個檔案都查核兩處授權：**散布檔案的頁面或儲存庫**，以及**檔案內的 VRM 中繼資料**。兩處不一致、或無法明確判定為 CC0 的檔案一律不用（清單在本文件最後）。

例外（2026-12-01 起）：VRoid 舊測試版的幾個範例模型，檔案內 `licenseName` 寫 `Other` 而不是 `CC0`，但 pixiv 官方說明頁逐一寫明該模型是 CC0，而且檔案內所有權限欄位都是允許（含再散布、改作、不需標示作者）。這種「官方原作者頁明寫 CC0、檔案內沒有任何一項限制」的情況視為合格；檔案內只要有一項禁止或限制，仍然不用。

## 總表

| 資料夾 / 檔案 | VRM 版本 | 大小（位元組） | 授權查核結果 |
| --- | --- | ---: | --- |
| `cool-banana/24_CoolBanana.vrm` | 0.x | 1,493,788 | 兩處都寫 CC0 |
| `vroid-hairsample-female/HairSample_Female.vrm` | 0.x | 5,685,948（原檔 17,954,972，貼圖重壓） | 兩處都寫 CC0 |
| `shapell-vrm1/shapell.vrm` | 1.0 | 10,574,156 | 兩處都指向 CC0，**但檔案內有四個使用限制欄位與 CC0 不符，見下方說明** |
| `vroid-sample-shibu/AvatarSample_D.vrm` | 0.x | 16,851,352 | 官方頁 CC0；檔案內 `Other`，權限全部允許 |
| `vroid-sample-vivi/AvatarSample_E.vrm` | 0.x | 17,936,516 | 官方頁 CC0；檔案內 `Other`，權限全部允許 |
| `vroid-sample-vita/AvatarSample_F.vrm` | 0.x | 14,198,800 | 官方頁 CC0；檔案內 `Other`，權限全部允許 |
| `vroid-sample-victoria/AvatarSample_G.vrm` | 0.x | 15,321,932 | 官方頁 CC0；檔案內 `Other`，權限全部允許 |
| `vroid-fumiriya/Sakurada_Fumiriya.vrm` | 0.x | 19,589,760 | 官方頁 CC0；檔案內 `Other`，權限全部允許 |
| `vroid-hairsample-male/HairSample_Male.vrm` | 0.x | 18,947,896 | 兩處都寫 CC0（官方頁也寫 CC0） |
| `pm-oldmoustache/04_OldMoustache_Avatar.vrm` | 0.x | 1,285,600 | 兩處都寫 CC0 |
| `pm-bizdude/100Avatars_102_Bizdude.vrm` | 0.x | 2,220,768 | 兩處都寫 CC0 |

## 1. `cool-banana/24_CoolBanana.vrm`

- **VRM 版本**：0.x（`specVersion` 0.0，`exporterVersion` UniVRM-0.58.1）
- **來源**：Polygonal Mind 官方儲存庫 <https://github.com/PolygonalMind/initiative-opensource-release>
  - 檔案路徑：`PolygonalMind_OpenSource/2003_100AvatarsR1AssetPack/24_CoolBanana/24_CoolBanana.vrm`
  - 下載網址：<https://raw.githubusercontent.com/PolygonalMind/initiative-opensource-release/main/PolygonalMind_OpenSource/2003_100AvatarsR1AssetPack/24_CoolBanana/24_CoolBanana.vrm>
  - 下載當時 `main` 分支的提交：`3f04639098df37342e2d6fa8a7193a7acfcbe73b`（2023-08-10）
- **授權**：CC0 1.0
  - 散布處：儲存庫 `README.md` 寫明「This projects falls under the license **CC0**」；`License.md` 是 CC0 1.0 Universal 全文。
  - 檔案內：`extensions.VRM.meta.licenseName` = `CC0`；`allowedUserName` = `Everyone`；`violentUssageName`、`sexualUssageName`、`commercialUssageName` 皆為 `Allow`。
- **作者（中繼資料）**：Polygonal Mind
- **SHA-256**：`6c00e4e0b9b811c9328920eebb9ffbddf38f286dd2f66fbd7edee3cffc631e7b`

## 2. `vroid-hairsample-female/HairSample_Female.vrm`

- **VRM 版本**：0.x（`specVersion` 0.0，`exporterVersion` VRoidStudio-0.14.0）
- **來源**：OpenGameArt「VRoid Studio CC0 models」<https://opengameart.org/content/vroid-studio-cc0-models>
  - 下載網址：<https://opengameart.org/sites/default/files/hairsample_female.zip>
  - 壓縮檔 14,314,392 位元組，SHA-256 `e00fc6618d37e03c501025a34fe599a0f0c9a3d2260415c26b194197def5bbe4`，裡面只有這一個 `.vrm`。
- **授權**：CC0
  - 散布處：該頁的 License 欄位是 CC0（連到 creativecommons.org/publicdomain/zero/1.0/），Author 欄位是「VRoid Project」。頁面說明這批模型出自 VRoid Studio 測試版、由 VRoid 以 CC0 釋出；其中 hair sample 是上傳者用 VRoid Studio 0.14.0 匯出的。
  - 檔案內：`extensions.VRM.meta.licenseName` = `CC0`；`allowedUserName` = `Everyone`；三個使用欄位皆為 `Allow`；`otherLicenseUrl` 是 VRoid Hub 的授權頁，參數全部為 allow、`credit=unnecessary`。
  - 未查核的部分：頁面引用的 pixiv 官方說明（vroid.pixiv.help 文章 4402614652569）對自動化工具回應 HTTP 403，這次沒有讀到原文。
- **作者（中繼資料）**：VRoidプロジェクト
- **SHA-256**：原檔 `d9ef39f04e54b3684d31a8db47efe4c2537b80f1bc15dedce3ae3d1d2acebda2`
- **改過（2026-12-08）**：為了縮小安裝包，用 `tools/yugodo-install/shrink_vrm.py --jpeg 90 --nml-jpeg 90 --max-size 1024` 重壓貼圖：不透明的顏色貼圖和法線貼圖改存 JPEG（品質 90），其中 2048 的（身體、衣服、身體法線）縮成 1024；帶透明的貼圖無損重壓（逐像素和原檔相同）；縮圖（Thumbnail，只在選角色時顯示）從 2048 縮到 512 寬；網格、骨架、表情、中繼資料沒動。算圖比對（全身、臉、上半身，同鏡頭、T-pose）角色區 PSNR 49.2／46.5／44.2 dB，原尺寸看不出差別，放大後肩膀接縫、腰帶邊的細線稍軟；使用者看過四版比對後選這版。17,954,972 → 5,685,948 位元組，現在的 SHA-256 `7ad9623028da6922b177a506875d83e2b836381920eab4ed113f6e8da9825e65`。CC0 允許改作。

## 3. `shapell-vrm1/shapell.vrm`

- **VRM 版本**：1.0（`specVersion` 1.0；`asset.generator` 是 VRM Add-on for Blender v4.7.2）
- **來源**：<https://github.com/Cookieboty/companion-desk-models>，標籤 `shapell-v1.0.3`（提交 `014dc97f3d5ffe96d6591c6bb35a22434d6af9f6`）
  - 下載網址：<https://github.com/Cookieboty/companion-desk-models/releases/download/shapell-v1.0.3/shapell.vrm>
  - 下載後的 SHA-256 與該儲存庫 `catalog.json` 公布的值相同。
  - 原始模型是 lowteq 的「シャペル」v1.0.3：<https://booth.pm/ja/items/1349366>。這個 VRM 1.0 檔**不是原作者匯出的**，而是上述儲存庫用 Blender 4.2 和 VRM Add-on 從原作者的 `.blend` 轉出來的（貼圖縮到 2048 像素）。
- **授權**：CC0 1.0
  - 散布處：`catalog.json` 標示 `"license": "CC0-1.0"`，並附上原作者壓縮檔裡的 `LICENSE.txt`（內容是 CC0 1.0 Universal；一併存放在同一個資料夾，SHA-256 `08e64d765004051e1d3678151e000ee4ccc7c2f0577555ed1fe868d7e454cab5`）。
  - 原作者頁面：BOOTH 商品標題是「【CC0】オリジナルアバター「シャペル」【VRChat想定】」，內文 LICENSE 為 CC0 1.0 Universal。
  - 檔案內（`extensions.VRMC_vrm.meta`）：
    - `licenseUrl` = `https://vrm.dev/licenses/1.0/`（VRM 1.0 規格要求填這個網址，1.0 沒有可以直接填 CC0 的欄位）
    - `otherLicenseUrl` = `https://creativecommons.org/publicdomain/zero/1.0/`
    - `avatarPermission` = `everyone`、`commercialUsage` = `corporation`、`creditNotation` = `unnecessary`、`allowRedistribution` = `true`、`modification` = `allowModificationRedistribution`
    - `allowExcessivelyViolentUsage`、`allowExcessivelySexualUsage`、`allowPoliticalOrReligiousUsage`、`allowAntisocialOrHateUsage` = **`false`**
- **需要留意的地方**
  - 上面最後四個欄位是轉檔工具的預設值，比 CC0 嚴格，和「CC0」的說法不完全一致。授權名稱在散布處、原作者頁面和檔案內三處都是 CC0，但如果要求「檔案內的權限欄位也必須全部開放」，這個檔案不合格，請刪掉 `shapell-vrm1` 資料夾。
  - 散布處是個人維護的小型儲存庫，不是 VRM Consortium 或 pixiv 的官方來源。
  - 這是目前唯一的 VRM 1.0 測試檔。刪掉之後，VRM 1.0 的實際檔案驗證就沒有了（對應的測試會自動略過）。
- **作者（中繼資料）**：lowteq
- **SHA-256**：`6c9b76ce5f32a03f06c631797dd2fc7a485264b109738bca0987290b2ae77992`

## 4–9. VRoid 舊測試版範例模型（2026-12-01 加入，給戶外人群換人用）

共同資料：

- **下載處**：OpenGameArt「VRoid Studio CC0 models」<https://opengameart.org/content/vroid-studio-cc0-models>（上傳者把 VRoid Studio 舊測試版附的範例模型匯出成 VRM；頁面 License 欄位是 CC0，Author 是「VRoid Project」）。每個 zip 只含一個 `.vrm`，下載後解出來直接放進資料夾。
- **官方授權**：pixiv 的說明頁「VRoid Studio 旧ベータ版のサンプルモデルに利用条件はありますか？」<https://vroid.pixiv.help/hc/ja/articles/4402614652569> 把模型分成兩類：AvatarSample_A／B／C 是「個別の利用条件があるモデル」（不是 CC0，不收）；素体モデル、HairSample_Male／Female、β Ver AvatarSample_1～4 列在「CC0ライセンスのモデル」底下。各模型的個別頁都寫「CCライセンス（※）は「CC0」です。素体、衣装等の改変はOKですので、自由に利用してください。」並附 CC0 宣告，例如「pixiv Inc. has waived all copyright and related or neighboring rights to Vita」。
  - 個別頁另有一句：「VRMファイルの利用には VRoid Hubの利用規約 に同意いただく必要があります」。這是針對從 VRoid Hub 下載 VRM 的人；這裡的檔案不是從 VRoid Hub 下載的。
  - 官方頁也請大家「良識ある利用」（善意使用），不是法律限制。
- **檔案內**（`extensions.VRM.meta`）：作者 `VRoidプロジェクト`；`allowedUserName` = `Everyone`；`violentUssageName`、`sexualUssageName`、`commercialUssageName` = `Allow`；`otherLicenseUrl` 是 VRoid Hub 授權頁，參數 `redistribution=allow`、`modification=allow`、`credit=unnecessary`、`corporate_commercial_use=allow`，沒有任何限制。`licenseName` 一項各檔不同，見下表。

| 資料夾 / 檔案 | 角色（檔案內 `title`） | 官方個別頁（寫明 CC0） | 下載的 zip（位元組、SHA-256） | 檔案內 `licenseName`、匯出工具 | `.vrm` SHA-256 |
| --- | --- | --- | --- | --- | --- |
| `vroid-sample-shibu/AvatarSample_D.vrm` | 千駄ヶ谷渋（β Ver AvatarSample_1，黑色前下がりボブ） | <https://vroid.pixiv.help/hc/ja/articles/360012381793> | `avatarsample_d_0.zip`，13,601,220，`311a383b0b63b55102c82efa5ab2afec0dfcccc1cc6fa2db10fd5583981b3167` | `Other`，UniVRM-0.44 | `9adf1b44e959d2688d62c2dd558e74315d6aa40e3bf8d281390b7a85dc0df9b7` |
| `vroid-sample-vivi/AvatarSample_E.vrm` | ビビ（β Ver AvatarSample_2，茶色ボブ，較矮） | <https://vroid.pixiv.help/hc/ja/articles/360014900273> | `avatarsample_e.zip`，14,959,110，`3b6808e241102221625380d3e5d6911efb5cd484f290bfa16955e1b65856b6b1` | `Other`，UniVRM-0.44 | `aea824cc43a95dd022a57d460ed901534a45fc2ac195f26ffc4d0d5beb0d7911` |
| `vroid-sample-vita/AvatarSample_F.vrm` | ヴィータ（β Ver AvatarSample_3，銀髮藍挑染、貓耳髮飾） | <https://vroid.pixiv.help/hc/ja/articles/360014900113> | `avatarsample_f.zip`，11,165,899，`e187569ebb25b34800b28daf6d75680f8b8945811b368d8478660d8f2798ebd1` | `Other`，UniVRM-0.44 | `d8eff1ed09b41afb94e30da27997560fb901dde925c813f835ab1986708521bb` |
| `vroid-sample-victoria/AvatarSample_G.vrm` | ヴィクトリア・ルービン（β Ver AvatarSample_4，蓬鬆金髮） | <https://vroid.pixiv.help/hc/ja/articles/360014900233> | `avatarsample_g.zip`，12,244,783，`3dc643aa55bf565512aa445775943b3ee93c71dc157b8ea8394863d494811b34` | `Other`，UniVRM-0.44 | `ad5750ce944b708155abb7ac6807e19d7f5e73a939f0ee32daf0539acfca57c0` |
| `vroid-fumiriya/Sakurada_Fumiriya.vrm` | 桜田 史利矢（男性，茶髮，高個子） | <https://vroid.pixiv.help/hc/ja/articles/360014788554> | `sakurada_fumiriya.zip`，15,862,898，`f3c53eea11398c7ed650d686a1e19e0823122068280ed4adc8105c9913e9fc66` | `Other`，UniVRM-0.44 | `a36e91b81518c59f6da0e3f34a176b79090a8c68cc6bd5fe03c1560744b283f3` |
| `vroid-hairsample-male/HairSample_Male.vrm` | HairSample_Male（男性） | 總覽頁的 CC0 清單（上方 4402614652569） | `hairsample_male.zip`，15,474,155，`ba87440272b157a443dbe2cddb375eb175bce3586a45a84779bb018a5e730129` | `CC0`，VRoidStudio-0.14.0 | `4af2194f90ba846f3b13c00b50b14262419062d2171d17de922bcce2f89979c7` |

- zip 網址都是 `https://opengameart.org/sites/default/files/<zip 檔名>`。
- `Sakurada Fumiriya.vrm` 原檔名有空白，放進來時改成 `Sakurada_Fumiriya.vrm`，內容沒動。
- 官方總覽頁的「千駄ヶ谷 渋」個別頁（360012381793）的照片說明提到「左はダークネスバージョン」，所以同一頁也涵蓋 `AvatarSample_D_Darkness`。

## 10–11. Polygonal Mind 100Avatars（2026-12-01 加入）

來源、授權和第 1 項 Cool Banana 相同：<https://github.com/PolygonalMind/initiative-opensource-release>，提交 `3f04639098df37342e2d6fa8a7193a7acfcbe73b`（2026-12-01 仍是 `main` 最新），儲存庫 `README.md` 寫「This projects falls under the license **CC0**」。檔案內 `licenseName` = `CC0`，`allowedUserName` = `Everyone`，三個使用欄位皆為 `Allow`，作者 `Polygonal Mind`。

| 資料夾 / 檔案 | 儲存庫內路徑 | 匯出工具 | SHA-256 |
| --- | --- | --- | --- |
| `pm-oldmoustache/04_OldMoustache_Avatar.vrm`（八字鬍老先生） | `PolygonalMind_OpenSource/2003_100AvatarsR1AssetPack/04_OldMoustache/04_OldMoustache_Avatar.vrm` | UniVRM-0.62.0 | `71a49bdf542e50fb368c065f07666a582f1e890a055620ffe195b0c8cf13d75b` |
| `pm-bizdude/100Avatars_102_Bizdude.vrm`（西裝上班族，身高約 2 公尺） | `PolygonalMind_OpenSource/2103_100AvatarsR2AssetPack/102_BizDude/100Avatars_102_Bizdude.vrm` | saturday06_blender_vrm_exporter_experimental_2.4.8 | `1588a8d2d9d32fec6af4f4f0db84532aa3a99827726af80a536b2b8044bf5e68` |

下載網址是 `https://raw.githubusercontent.com/PolygonalMind/initiative-opensource-release/3f04639098df37342e2d6fa8a7193a7acfcbe73b/<儲存庫內路徑>`。

## 查過、合格但這次沒放進來的檔案

都是 CC0、下載網址同上，需要時可以照同樣方式加入：

- OpenGameArt 同一頁的 `avatarsample_d_darkness.zip`（千駄ヶ谷渋的暗黑版，檔案內 `CC0`）、`base_female.zip`、`base_male.zip`（新建角色時的素體，檔案內 `CC0`，官方頁 <https://vroid.pixiv.help/hc/ja/articles/900000088126>）。和已收的角色太像或太素，所以沒放。
- 同一頁的 `sendagaya_shino.zip`：先前因檔案內 `Other` 不收；官方個別頁 <https://vroid.pixiv.help/hc/ja/articles/360013482714> 寫明 CC0，依上面的例外規則其實合格，這次沒下載。
- Polygonal Mind 100Avatars 其他人形角色，例如 `38_Kate`、`52_Jennifer`（已下載查過，檔案內 `CC0`），以及 `47_David`、`53_Erika`、`56_Olivia`、`69_Kyle` 等（沒逐一下載查核）。

## 查過但沒有採用的檔案

| 檔案 | 不採用的原因 |
| --- | --- |
| vrm-c/vrm-specification 的 `samples/`（Seed-san、VRM1_Constraint_Twist_Sample、三個功能測試檔） | 各自的 README 寫的是 VRM Public License 1.0（著作權屬 VirtualCast 或 pixiv），不是 CC0。Seed-san 還要求標示作者。 |
| pixiv/three-vrm 範例裡的 `VRM1_Constraint_Twist_Sample.vrm` | 同上，是同一個檔案。 |
| VRoid 的 AvatarSample_A / B / C | pixiv 另訂使用條件，不是 CC0。 |
| OpenGameArt 同一頁的 `sendagaya_shino.zip` | 2026-11-22：頁面寫 CC0，但檔案內 `licenseName` 是 `Other`，兩處不一致。（2026-12-01 補查：pixiv 官方個別頁寫明 CC0，依開頭的例外規則其實合格，見上一節。） |
| Open Source Avatars 登錄的 NeonGlitch86 `SBW_86.vrm` | 登錄資料寫 CC0，檔案內卻是 `Redistribution_Prohibited`。 |
| MJMoonbow/VRMavatars | 儲存庫寫 CC0，檔案內卻是 `Redistribution_Prohibited`。 |
| V-Sekai/godot-vrm 的 `Godette_vrm_v4.vrm` | 檔案內是 `CC_BY`。 |
| VRoid Hub「歴代サンプルモデル」的 VRM 1.0 版（Vita、Sendagaya_Shino、Darkness_Shibu） | 一位 VRoid Hub 使用者把 VRoid 測試版的 CC0 範例模型轉成 VRM 1.0。實際讀過的是 Vita 那一頁：說明寫「全部是 CC0」，使用條件每一項都是允許、不需標示作者。權限欄位比 Shapell 乾淨，可能是更合適的 VRM 1.0 測試檔，但下載需要登入 pixiv 帳號，所以沒有下載；另外兩頁沒有逐一讀過。網址：<https://hub.vroid.com/en/characters/4593660874193246717> |

## 重新查核的方法

```powershell
# 核對雜湊值
Get-FileHash models\cool-banana\24_CoolBanana.vrm -Algorithm SHA256

# 印出檔案內的中繼資料（license 欄位含原始權限值）
.\target\release\yugodo.exe info --model models\shapell-vrm1\shapell.vrm
```
