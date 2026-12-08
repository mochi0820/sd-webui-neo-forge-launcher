# SD WebUI Neo Forge Launcher

**SD WebUI Neo Forge Launcher**（側邊欄品牌簡稱：**NEO FORGE**）是一款專為 **SD WebUI Neo Forge** 打造的桌面啟動器與工作流程控制台，採用 Tauri 架構搭配前端控制台介面，整合啟動管理、參數與預設集檢視、本機模型與 Wildcards 詞庫管理、擴充套件 Git 更新與即時硬體監控。

---

## 核心功能一覽

* **啟動控制台（Launch）**
  * 支援一鍵啟動、中止啟動、停止服務，以及啟動後開啟／重新整理 WebUI 網頁介面，並透過 `CREATE_NO_WINDOW` 隱藏外部 CMD 黑視窗，將輸出日誌即時串流至內嵌控制台。
  * 提供最新輸出圖片預覽、即時採樣進度／預覽輪詢（`/sdapi/v1/progress`）、資料夾異動監看，以及常用目錄快捷開啟（`Model`、`LoRA`、`詞庫`、`圖庫`、`VAE`、`Embed`）。
  * 支援權重存檔點（Checkpoint）選取與重新整理、正反向提示詞編輯與載入（`ui-config.json`）、普通生成與無限生成控制、批次與每批數量設定，以及高解析度修復（Hires Fix）參數調整。
  * 底部橫向硬體狀態列即時顯示 CPU、RAM 與 GPU 使用率與容量資訊。
* **預設集與參數（Profiles）**
  * 支援切換 `txt2img` 與 `img2img` 檢視本機 `config-txt2img.json` / `config-img2img.json` 預設集，提供詳細指標檢視、ADetailer 槽位摘要與一鍵套用／寫入設定。
  * 支援檢視與修改 `COMMANDLINE_ARGS`，提供常用啟動參數一鍵增減按鈕並可寫回 `webui-user.bat`。
* **模型與 Wildcards（Models & Wildcards）**
  * 自動掃描 `models/` 各子資料夾與嵌套子目錄，依 `.civitai.info`（備援 `.json`）解析 `model name`、`baseModel`、`baseModelType` 與 `activation text`，卡片顯示不透明實心類型標籤、底模資訊與 `<lora:name:權重>,{activation text},` 一鍵複製語法。
  * 支援依模型顯示名稱（A → Z / Z → A）、修改時間與檔案大小排序、關鍵字搜尋、窄版資料夾側欄（`w-56`）與 `Reload` 重新掃描。
  * 內建 Wildcards（`.yaml` / `.yml` / `.txt`）清單、排序、編輯儲存、隨機抽詞測試與 `__詞庫__` 語法複製。
* **擴充套件管理（Extensions）**
  * 掃描 `extensions/` 目錄的 Git 狀態與分支，支援單一或批次執行 `git pull` 更新（遇本機異動會自動暫存處理），並可開啟對應目錄。
* **系統設定與行程生命週期（Settings & Lifecycle）**
  * 支援自動偵測或手動指定 Neo Forge 根目錄與各項檔案／目錄路徑，設定雙色 HEX 漸層主題、圖片預覽模式（自動抓最新／自選照片）與相片瀏覽器。
  * 關閉啟動器視窗時會同步終止 WebUI 行程樹與資料夾監看器，並清理 WebUI 目錄下殘留的 `python.exe`／`cmd.exe` 程序，避免重開啟動器後殘留行程導致無法停止服務。

---

## 版本號同步

發佈 `2.0.0` 時，請確認以下檔案的版本號皆已對齊為 `2.0.0`：

* `src/index.html`（介面版本標示 `v2.0.0`）
* `src-tauri/Cargo.toml`（`version = "2.0.0"`）
* `src-tauri/tauri.conf.json`（`"version": "2.0.0"`）
* `package.json`（若專案有定義版本欄位，建議同步為 `"2.0.0"`）

---

## 開發與建置指令

在專案根目錄（`C:\Users\user\neoforge-launcher`）執行以下指令：

```bash
# 啟動開發模式
npm run tauri dev

# 建置正式版本執行檔／安裝檔
npm run tauri build
```

---

## 發佈至 GitHub 流程

1. 確認 `.gitignore` 已排除 `node_modules`、`dist`、`src-tauri/target`、`src-tauri/gen` 與暫存／備份檔。
2. 提交並推送 `main` 分支：
   ```bash
   git add .
   git commit -m "chore: release v2.0.0"
   git branch -M main
   git push -u origin main
   ```
3. 建立並推送 `v2.0.0` 標籤後，至 GitHub Releases 建立 `v2.0.0` 發佈說明並附上建置產物：
   ```bash
   git tag v2.0.0
   git push origin v2.0.0
   ```
