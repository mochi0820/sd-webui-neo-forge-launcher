# SD WebUI Neo Forge Launcher

Windows 桌面啟動器，專為 [Stable Diffusion WebUI Neo Forge](https://github.com/lllyasviel/stable-diffusion-webui-forge) 設計。以 Tauri 2 建置，提供 WebUI 啟動控制、生成參數管理、本機模型與 Wildcards 瀏覽、Extensions 更新及硬體監控。

## 功能

### Launch｜啟動與生成控制
- 啟動、停止及中止 Neo Forge，並可開啟或重新整理 WebUI。
- 將 WebUI 輸出即時顯示於內嵌終端，避免額外 CMD 視窗。
- 顯示最新生成圖片，並輪詢生成進度與預覽。
- 編輯正向／反向提示詞，載入 `ui-config.json` 中的設定。
- 支援一般生成、連續生成、批次數量、每批張數及 Hires. fix 參數。
- 快速開啟 Checkpoint、LoRA、VAE、Embedding、Wildcards 與圖片等常用目錄。
- 顯示 CPU、RAM、GPU 使用狀態。

### Profiles｜預設集與啟動參數
- 切換檢視 txt2img、img2img 預設集。
- 讀取 `config-txt2img.json` 與 `config-img2img.json`，檢視參數及 ADetailer 槽位資訊。
- 套用或寫入預設集設定。
- 檢視及編輯 `COMMANDLINE_ARGS`，並將設定寫回 `webui-user.bat`。

### Models & Wildcards｜模型與詞庫
- 掃描 `models/` 下的資料夾及巢狀目錄。
- 讀取模型旁的 `.civitai.info`，必要時以 `.json` 作為備援，顯示模型名稱、底模類型及 Activation Text。
- 依名稱、修改時間或檔案大小排序，並提供關鍵字搜尋及重新掃描。
- 一鍵複製 LoRA 語法與 Activation Text。
- 瀏覽及編輯 `.yaml`、`.yml`、`.txt` Wildcards 檔案。
- 提供隨機抽詞測試及 `__wildcard_name__` 語法複製。

### Extensions｜擴充套件管理
- 掃描 `extensions/` 內的 Git 儲存庫及分支狀態。
- 支援單一或批次執行 `git pull`。
- 更新前會處理本機變更，並可直接開啟擴充套件資料夾。

### Settings｜路徑與外觀
- 自動偵測或手動指定 Neo Forge 根目錄及相關檔案、資料夾路徑。
- 自訂雙色 HEX 漸層主題。
- 設定生成圖片預覽方式：自動取得最新圖片或手動選取。
- 可開啟圖片瀏覽器。

### Process Lifecycle｜行程管理
- 關閉啟動器時，會終止由啟動器管理的 WebUI 行程樹及資料夾監看程序。
- 清理 WebUI 目錄下殘留的 `python.exe`、`cmd.exe`，降低重複啟動後發生程序殘留的情況。

## 系統需求

- Windows 10 / 11。
- 已安裝並可正常啟動的 Stable Diffusion WebUI Neo Forge。
- 使用 Extensions 更新功能時，需安裝 Git。
- 若從原始碼建置，需準備 Node.js、npm、Rust 工具鏈及 Tauri 2 所需的 Windows 建置環境。

## 安裝與使用

1. 前往 [Releases](https://github.com/mochi0820/sd-webui-neo-forge-launcher/releases) 下載 Windows 安裝檔。
2. 執行安裝程式完成安裝。
3. 開啟 **SD WebUI Neo Forge Launcher**。
4. 在 Settings 確認 Neo Forge 根目錄及相關路徑。
5. 回到 Launch 頁面啟動 WebUI。

> 啟動器是 Neo Forge 的管理工具，不包含 Neo Forge 本體、模型或擴充套件。請先自行安裝並完成 Neo Forge 的基本設定。

## 從原始碼建置

### 環境
- Node.js 與 npm
- Rust（含 Windows MSVC 建置工具鏈）
- Tauri 2 所需的 Windows 開發環境與 WebView2 Runtime

### 指令

```bash
git clone https://github.com/mochi0820/sd-webui-neo-forge-launcher.git
cd sd-webui-neo-forge-launcher
npm install
```

啟動開發版本：

```bash
npm run tauri dev
```

建置 Windows 安裝檔：

```bash
npm run tauri build
```

安裝檔建置目標為 Windows NSIS。Tauri 設定會在安裝時使用 WebView2 bootstrapper。

## 技術

- **Desktop:** Tauri 2
- **Backend:** Rust
- **Frontend:** 專案內的 `src/` 前端資源
- **Installer:** Windows NSIS

## 專案

- Repository: https://github.com/mochi0820/sd-webui-neo-forge-launcher
- Issues: https://github.com/mochi0820/sd-webui-neo-forge-launcher/issues
- Releases: https://github.com/mochi0820/sd-webui-neo-forge-launcher/releases

## License

請以 Repository 中的 LICENSE 檔案所載條款為準。
