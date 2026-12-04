# Joseph 遷移提案：OpenBar 工作流程、Rust 全端與 MIT

狀態：提案｜基準日期：2026-12-04｜範圍：行情、終端、腳本、MCP、執行引擎、SDK、部署與測試

- [決策摘要](#決策摘要)
- [TradeX 替換清單](#tradex-替換清單)
- [行情設計與商品矩陣](#行情設計與商品矩陣)
- [介面、繪圖、腳本與交易](#介面繪圖腳本與交易)
- [實作順序與交付](#實作順序與交付)
- [Unit、integration 與 system 測試](#測試計畫)
- [MIT 發布條件](#mit-發布條件)

## 決策摘要

以 OpenBar v0.12.12 的行情行為與圖表操作為參考，將 Joseph 的 production
程式遷入 Rust workspace。行情由 Rust 直接接資料供應商，終端由 Rust 編譯成
WebAssembly，繼續在瀏覽器提供 Joseph 的多人工作區。延續現有 Market 與
Execution 服務邊界，讓新商品可以先上圖、篩選與回放，再獨立評估交易支援。

分兩個發布里程碑。**第一個里程碑**替換全部 TradeX 來源、繪圖橋接和
發行內容，完成檔案級權利審核後，才將合格的新版發行物標示為 MIT。
**第二個里程碑**移除 production 對 Python、Node 和 Go 的必要依賴，
包括腳本執行路徑、執行引擎與終端。兩者可分開交付，前者以來源和發布
內容驗收，後者以功能、執行環境和資料遷移驗收。

| 決策 | 落地方式 |
| --- | --- |
| OpenBar 整合 | 固定上游 commit，移植可確認來源的 MIT 邏輯或依行為規格重寫。逐檔記錄來源、修改與 notices。 |
| 終端 | 採用 OpenBar 的操作流程，在 Joseph Web 介面重建圖表和工作區。保留既有登入、分享、租戶、交易與 DEMO 入口。 |
| 行情 | 採用 OpenBar 的歷史查詢、串流、商品搜尋及批次報價分工，延續 Joseph 的事件時間、修訂、來源追蹤與權限。 |
| Rust 範圍 | 第一方 production 程式以 Rust 撰寫。過渡期保留獨立的相容環境。第三方專有 broker gateway 依獨立部署與授權審查處理。 |
| 產品取捨 | 優先保住現有功能和資料。OpenBar 原生桌面封裝和完整 Pine 生態列為獨立決策，核心遷移以瀏覽器與 Rust 腳本介面交付。 |

## 原始碼依據

| 專案 | 固定版本 | 交叉檢查範圍 |
| --- | --- | --- |
| Joseph | `8c0becbd7282c9d59188c0b035e31a3f6a23002c` | 全工作區盤點、Graphify 結構圖及更新、現行服務啟動與 API、market ports、繪圖和工作區、scripts/MCP、OMS/風控、測試、部署及授權。 |
| TradeX | `f8532c31af5060ee4dbafcce11fef0ea8f984aeb` | 鎖定的本地快照，105 個受雜湊驗證的檔案。對照 feed plugins、hub、瀏覽器 bundles 的 notices，及 Joseph 導入 commit `f446765` 的變更。 |
| OpenBar | `ebf5d151c3c9501a674e501e0233f6f7eff8e4ac` | GitHub Pages 與 checkout 的 README、Go module、`work/market`、`work` 的 UI/state、Pine、測試及授權。網站功能以所固定的 source 為準。 |

審閱以原始碼、測試和設定為依據，涵蓋三個專案的版本控制樹。
依賴、快取、媒體、編譯產物與 secrets 以盤點為主。供應商端點、帳號權限、
效能與實際交易行為在實作階段以測試驗證。Joseph 的文件有版本落差，
例如舊的 licensing report 仍稱 root 為 MIT，應以現行
[根授權](../LICENSE)、[NOTICE](../NOTICE) 與發行設定為準。
[Joseph 架構](architecture/INDEX.md) · [TradeX 整合紀錄](TRADEX_INTEGRATION.md) ·
[TradeX 快照清單](../joseph-terminal/third_party/tradex/UPSTREAM.json) ·
[TradeX 固定原始碼](https://github.com/saifullahshafin/open-source-tradingview/tree/f8532c31af5060ee4dbafcce11fef0ea8f984aeb) ·
[OpenBar 網站](https://margbug01.github.io/OpenBar/) · [OpenBar 固定原始碼][openbar]

## TradeX 替換清單

| 目前的落點 | 替換工作 | 可驗收結果 |
| --- | --- | --- |
| `joseph-terminal/third_party/tradex/` | 退役上游快照、其中的 Vela、Vela-pinets、PineTS、其他 vendored assets 及 `upstream-check.mjs`。由 MIT 移植來源清單接替版本追蹤。 | 新 source archive、靜態輸出與容器層都無 TradeX 內容。舊發行版仍能取得對應 source 和 notices。 |
| `market_data/adapters/public_sources.py`、`deriv.py` | 兩個檔案皆標示 AGPL、具有 TradeX 歸屬。採 OpenBar 的 Binance／Bybit／MEXC 設計。OKX、Coinbase、Kraken、Deriv 各自依供應商公開規格獨立實作，並替換衍生 fixture。 | 原有 instrument ID 與網路語意可核對。每個已上線的來源都有可驗收替代。缺項須先在規格與發布決策中明列。 |
| `market_data/adapters/{factory,base}.py`、`bootstrap.py`、合約、行情測試 | 追查導入 commit 及後續重構。對 `public_sources` 的 venue 註冊、預設值、provider-specific 條件、測試與 fixture 分別記錄處置。原有 Binance/MEXC 等 adapter 的可重用部分也核對來源。 | 編譯與部署組態只接替代入口。合法保留的獨立 Joseph 邏輯有來源紀錄。 |
| `packages/drawing-tools/src/reference/`、`packages/drawing-tools/package.json`、`pnpm-lock.yaml` | 移除 `lightweight-charts-drawing@0.6.2` 及橋接。這個 npm 套件本身是 MIT，移除是為了完成繪圖替換。追查 `drawing-toolbar`、`drawing-favorites`、`reference-settings`、schema 與互動測試。 | 可讀舊 `reference.*` 資料。Rust 重建的常用工具可編輯，遺留工具可保留及匯出。 |
| 終端 footer、`/notices`、`LICENSE`、`NOTICE`、各 manifest、README、現行授權報告 | 待來源審核完成後，更新整體授權與現存第三方歸屬。留下歷史文件，清楚標記適用版本。 | UI、source、容器上的授權可互相對應。 |
| `joseph-terminal/Dockerfile`、market Dockerfile、Compose、`.github/workflows/{ci-cd,security}.yml` | 移除 snapshot 複製與 AGPL 專用檢查，更新 OCI SPDX labels。清理 `.github/codeql/config.yml`、`.gitleaks.toml`、`.gitattributes` 及 lint/format/dependency-cruiser 的快照例外。 | CI 以新發行物 SBOM、來源清單、容器層、前端輸出、lockfile 及 notices 為準。 |

導入 commit 同時修改 Python scripts、MCP、heatmap 和共用 contracts。
逐檔用導入前的 Git 歷史、原始作者與內容比對確認來源，尤其留意後來更名
或搬移的檔案。對未能確認的部分，從允許來源和自己撰寫的行為規格重做，
並保留審查紀錄。Lightweight Charts 5.x 與 TradeX 繪圖套件有各自的
授權，過渡期若繼續出貨 Apache-2.0 的 Lightweight Charts，隨發行物保留
其授權及 attribution。
[原整合說明](TRADEX_INTEGRATION.md#license-and-source) ·
[終端第三方 notices](../joseph-terminal/docs/THIRD_PARTY_NOTICES.md)

## Rust 架構

```mermaid
flowchart LR
    T["瀏覽器 · Rust/Wasm Terminal"] -->|"REST / WebSocket"| M["Market · Axum/Tokio"]
    T -->|"既有 execution API"| E["Execution · Axum/Tokio"]
    P["市場資料供應商"] -->|"REST / WS / DIFF"| F["Rust feed adapters"]
    F --> M
    M -->|"隔離、版本化的 job 協定"| W["Rust / Wasm script worker"]
    M -->|"受認證的策略訊號"| E
    E -->|"風控 → OMS → 私有 adapter"| B["券商與交易所"]
    M --> D[("Market DB / trade archive")]
    E --> X[("Execution DB / vault")]
```

| 提案中的 crate 或 binary | 輸入與輸出 | 現有對應 |
| --- | --- | --- |
| `contracts`、`market-core`、`market-feeds` | 從 JSON Schema、fixture 和 API spec 驗證 Rust 模型。行情 core 負責 identity、交易日曆、OHLCV、coverage、事件合併及轉換。feed crate 實作供應商 port。 | `packages/contracts`、Market `domain`、`market_data/{app,adapters}` |
| `market-engine` | Axum REST/WS、單一行情協調層、租戶權限、scripts、篩選、訊號、警報、MCP、儲存與 metrics。 | Market `bootstrap.py`、`api`、`scripts`、`mcp`、`alerts`、`signals` |
| `chart-core`、`terminal-web` | Rust viewport、圖表 transform、繪圖、replay、workspace reducer。Leptos/Wasm 實作 Web shell、DOM controls 及 Canvas 2D renderer。Web 前端發送既有請求並消費行情事件。 | `chart-core`、`drawing-core`、`terminal-shell`、`apps/web` |
| `execution-core`、`execution-engine` | Rust Domain/Risk/OMS、private adapters、vault、audit、交易 reconcile、REST/WS。資料與金鑰獨立於 Market。 | `joseph_execution/{domain,risk,oms,reconciliation,adapters,api}` |
| `script-sdk`、`script-runner`、`candles-client` | Rust SDK 和隔離 job runtime。行情 CLI/SDK 維持 candles API 契約，提供批次、分頁、錯誤及資料輸出。 | `joseph_script`、`script-runner`、`joseph-candles` |

workspace 起步先建立用得到的 crates。候選基礎是 Tokio、Axum、Serde、
reqwest/rustls、WebSocket client、SQLx、`tracing`、`prost`。
以既有 decimal string 當 wire contract。先用真實精度邊界測試
`rust_decimal` 能否涵蓋 tick、qty、fee 與衍生運算，再決定採它或可覆蓋範圍的
decimal 實作。SQLite 為第一個持久層驗收目標，PostgreSQL 也納入測試矩陣。
Web 採 Leptos 與 Rust 驅動的 Canvas，先驗證 DPR、文字、指標拖曳和大圖，
再依 profile 判斷是否需要 GPU。保留 HTML/CSS 與 Wasm 工具鏈生成的瀏覽器
載入碼。市場域禁止依賴 UI、HTTP framework 和 broker adapters。
[Leptos 技術文件](https://docs.rs/leptos/latest/leptos/)

## 行情設計與商品矩陣

OpenBar 的 `Feed` 介面提供 `Klines`、`Stream`、`Symbols`、`Watch`。
`app.go` 依商品和週期共用訂閱，先載歷史，再追更新、退避重連和回補。
Go 的 `Bar` 以毫秒開盤時間搭配浮點 OHLCV。Rust 移植這些分工和互動，
沿用 Joseph 的 decimal、成交量單位、confirmed bar/revision、稀疏覆蓋、
REST/WS provenance 與持久化。OpenBar 的 `Stream` 有的是輪詢，Rust 以
capabilities 顯示實際傳輸方式，`NATIVE_WS` 只接受原生 WS。
[OpenBar 行情介面][ob-market] · [OpenBar 訂閱生命週期][ob-app] ·
[Joseph 行情 port](../joseph-market-engine/src/joseph/market_data/app/ports.py)

| 交付順序與市場 | OpenBar 原始碼行為 | Joseph Rust 交付 |
| --- | --- | --- |
| 首批：Binance 現貨、USDⓈ-M 永續 | `binance.go` 與 `perp.go` 將歷史 REST、K 線/mini-ticker WS、永續 funding 分開。 | 保留現有 Binance 永續/RWA 與 archive、增加現貨。對 Binance Vision 公開端點做來源級別的配置及驗證。 |
| 首批：Bybit 現貨、線性永續；MEXC 現貨、永續 | `exchange.go` 分 spot/linear。Bybit v5 和 MEXC 各有 REST/WS。MEXC 現貨解 Protobuf，永續有獨立協定。 | 取代 Bybit 的 TradeX 派生路徑，另外覆蓋 Joseph 既有 Bybit inverse/dated、MEXC futures Protobuf 及既有設定。對 inverse volume 用來源提供的數值和單位做測試。 |
| 首批：Binance、Bybit L2 | `market/depth.go` 請求 REST 深度，`orderbook.go` 預設每 1.5 秒更新；僅 Binance spot/USD-M 與 Bybit spot/linear。 | 共用有上限的 REST snapshot polling，面板與 `/v1/market/orderbook` 標示來源與 freshness。後續增量簿另驗證 sequence 與重建規則。 |
| 首批：OKX、Coinbase、Kraken 與 Deriv | 固定版 OpenBar 無對應 adapter。Joseph 的 OKX/Coinbase/Kraken 用 REST 輪詢，Deriv 用 OHLC WS 和歷史請求。 | 依官方介面獨立重寫。照顧 Coinbase 稀疏資料、Kraken 歷史分頁上限、Deriv 的 reference quote 和缺少 exchange volume。PAXG 與 XAUUSD 採獨立 identity。 |
| 同步保留：Joseph 原有來源 | OpenBar 沒有 Joseph 的 Fugle／官方 TWSE/TPEx、Alpaca IEX、Treasury/FRED、Hyperliquid、Lighter、Bitget 的原有路徑。 | 保留現行能力、憑證、archives、seconds/trade coverage、調整基準與市場分類，依序移植。CCXT compatibility 整理成移除前的呼叫者檢查。 |
| 第二批：CME、FX、美股/ETF、KOSPI、VIX、日股/日經 | `yahoo.go`、`listed.go`、`usdir.go` 用 Yahoo REST 歷史／輪詢與本地商品目錄。CME 有 ETH/RTH，FX 依 London day anchor 且無量，上游標示 CME 10 分鐘、韓股/日股 20、VIX 15、日經 30 分鐘延遲。 | 上游延遲是參考值，實際依 entitlement 與 provider metadata 顯示。Yahoo 與 Alpaca 分為不同 feed。CME 連續商品與單月合約分開。供應商批准後啟用，否則以合法替代供應商交付相同市場能力。 |
| 第二批：中國 A 股、港股、指數 | `eastfeed.go`、`eastmoney.go`、`tencent.go` 做前復權與有界輪詢，Eastmoney quotes/K 線 hosts 分別 cooldown，具 Tencent fallback。可取得的分鐘歷史依源不同。 | 首次切換明示備援源，驗證 identity、交易時段、currency、price basis。來源分開快取；同一視窗以單一來源重取，供研究和策略鎖定來源。 |
| 第三批：中國期貨 | `cnfutures.go`、`tqsdk.go` 支援六所、主連和單月合約，Shinnytech 帳號、共用 DIFF WS、夜盤與交易日分段。 | 主連和單月各有 ID，保留 rollover 與交易日；獨立行情憑證、按租戶和權限劃分連線。跨日、增量狀態和無權限重連驗證完成才上線。 |

官方網站的「十類市場」涵蓋多個資產群，不宜當作供應商或可交易市場的數量。
表中的 L2、funding、歷史上限和延遲要當作各 feed 的 capabilities。
[OpenBar 市場來源與限制][openbar-readme] · [OpenBar provider source][ob-providers] ·
[Joseph 市場資料範圍](MARKET_DATA_SCOPE.md)

### 行情契約與資料品質

1. **商品與來源。** 保留現有 `{venue}:{market_type}:{venue_market_id}`
   字串。新增市場前同步更新 Python 過渡驗證、Rust serde、JSON Schema 與
   舊終端的 validators。新增 market type/asset class/calendar 或 permission
   欄位前盤點舊 client 對 enum 的行為，透過 feature negotiation 或版本化
   contract 曝光。以 catalog mapping 解析 `BTCUSDT.P`、`CME:NQ`、
   `FX:EURUSD` 等 OpenBar alias。`InstrumentId` 與 provider、provider
   symbol、session、price basis 分欄，交易仍須有明確 broker mapping。
2. **REST、WS 與訂閱。** `list_instruments`、`history`、
   `subscribe_bars`、`watch_quotes`、`capabilities` 走共用 port，
   depth、funding、trades、archive、sparse coverage 走擴充能力。維持
   `/v1/instruments`、`/v1/candles`、`/v1/market/snapshot`、
   `/v1/market/orderbook`、`/v1/stream/market` 的既有契約。
   V1 暫以現行預設 feed 提供既有產品。額外來源的選擇用向後相容欄位或
   版本化合約。舊客戶端需能處理 `snapshot_required` 並依序 refetch、
   resubscribe。
3. **序列與恢復。** 同一商品、provider、週期、時段、price basis、傳輸
   模式、授權範圍內共用連線。首屏以 snapshot 水位加暫存 live updates
   串接。依 bar 開始時間及來源 revision 去重、拒絕過時事件。退避
   加 jitter、照 `Retry-After` 限流，斷線後回補缺口再恢復品質狀態。
   任務有取消、背壓、queue 上限和慢客戶端重同步。最後一個訂閱者離開
   後釋放。watchlist 的 quotes 與各圖的 candle 訂閱分開。
4. **時間與價格。** 內部用 UTC 毫秒、原始事件時間、接收時間和
   exchange-local trading date。自訂週期以能整除的 native bar 或 trades
   聚合，遇夜盤、午休、DST、假日、提早收盤、ETH/RTH 要正確對齊。
   既有 `RAW/SPLIT/ALL` 和 basis epoch 隔離 cache，新源記錄 adjustment
   種類。無量以 capability 和可選欄位呈現，相容舊規格時明示缺量。
   歷史不足回傳 coverage 與可恢復錯誤。歷史及延遲 feed 只在滿足既有
   策略最終性與 freshness 規則時可作輸入，執行價採交易系統確認的來源。
5. **資料權利。** 每個 provider 列開發、個人部署、hosted display、
   export、非展示用途與轉授權許可。快取、行情 WS、CSV、MCP、replay
   及 screener 都依相同 entitlement 檢查。Yahoo、Eastmoney、Tencent、
   Shinnytech 和各交易所先以授權及可維護性為啟用條件。帳密/金鑰透過
   backend secret store 與 redaction 管理。供應商的限制同時反映在
   開發 fixture、匯出、保留期間及用戶介面。
   [CME 資訊政策](https://www.cmegroup.com/market-data/license-data/information-policies.html) ·
   [Yahoo API 條款](https://legal.yahoo.com/us/en/yahoo/terms/product-atos/apitnc/index.html) ·
   [Shinnytech 認證規格](https://doc.shinnytech.com/tqsdk/latest/reference/tqsdk.auth.html)

## 介面、繪圖、腳本與交易

| 區域 | OpenBar 參考 | Joseph 交付及相容性 |
| --- | --- | --- |
| 頂欄與搜尋 | `topbar.go`、`searchbox.go`、`symsearch.go` | 鍵盤搜尋、分市場/來源標籤、常用 timeframe、快速輸入、自訂週期、ETH/RTH 切換。保留 Joseph 的 provider health、DEMO 和交易可用性提示。 |
| 圖表、分割與版面 | `chart.go`、`charttypes.go`、`pane.go`、`layout.go`、`compare.go` | 八種 OpenBar 圖型與可調整 split-tree 版面，依 41 種排列規格驗收。支援 pane maximize、十字線/時間/商品/週期同步。保留既有 1/2/4/8 工作區、popout、模板與 provenance。百分比比較使用同一觀測基準。 |
| 右側與底部面板 | `watchlist.go`、`orderbook.go`、`screener.go`、`replay.go`、`replay_trade.go` | 可停靠 watchlist、商品詳情、L2、screener、notes、回放與逐根操作。保留 Joseph 的 heatmap、alert manager、data health、portfolio 與歷史匯出。Replay 的 paper simulation 與 execution PAPER/LIVE 分組顯示。 |
| 繪圖 | `drawing*.go`、`avwap.go`、`measure.go`、`objtree.go` | 優先支援 OpenBar 的常用工具、精確輸入、物件樹、anchors、鎖定、隱藏、Z-order、undo/redo。保留 Joseph drawing ID、symbol、原始 anchors/style/content、模板及租戶歸屬。 |
| 指標與策略 | `indicator.go`、`script_editor.go`、`pine/`、`vpvr.go`、`strategy_view.go` | 移植工作流程與可確認來源的算法。先保住 Joseph built-ins、回測、租戶指標和警報 UI，再補 VPVR、進階指標和完整 Pine 相容面的評估。 |
| 設定與 agent 操作 | `settings.go`、`workspace.go`、`agent_api.go` | 沿用 Joseph 租戶及瀏覽器持久化。OpenBar 的本地 JSON、原生 updater、loopback API 提供流程參考。Joseph MCP 沿用權限和 API wiring，以 Rust SDK 實作。 |

驗收按可見操作和結果。以 Joseph 自己的標誌、配色、圖示、文字與版面細節
實作。支援鍵盤、焦點順序、可讀的圖表摘要和窄螢幕；桌面封裝有需求時可
共用同一 Rust 圖表核心。
[OpenBar 終端源碼][ob-app] · [OpenBar 版面][ob-layout] ·
[Joseph 終端原始碼](../joseph-terminal/apps/web/src/shell)

**繪圖資料遷移。** 先列出 Joseph 86 個 `reference.*` kind 到 Rust
tool 的對照。幾何、hit-test 與 handles 等價的項目使用穩定別名；無等價
項目保留完整 opaque payload，在物件樹標記相容狀態並可匯出。校對
instrument migration、anchor time/price、image/table、同圖多物件、樣式、
favourites、撤銷及 v1/v2 工作區。表格、圖片和其他既有可編輯工具須重建
或取得明確降級決策。以既有 schema 匯入和可逆匯出優先。格式升級用
copy-on-write，備份原始 bytes，保存未知版本和欄位，重複匯入可驗證一致。
[工作區 importer](../joseph-terminal/packages/terminal-shell/src/persistence.ts) ·
[繪圖橋接](../joseph-terminal/packages/drawing-tools/src/reference/index.ts)

**腳本。** 現有 `joseph_script` 支援 Indicator、Strategy、Filter、Alert
及輔助程式、plugin catalog、pool/caching、immutable versions、activations。
第一階段讓 Rust 服務透過版本化 job contract 呼叫隔離的 Python 相容 worker。
Rust 的 built-ins 和 SDK 相繼按 fixture 驗證。租戶自訂腳本目標為受控的
Rust/Wasm guest，以 Wasmtime 或同等沙箱限制 fuel、時間、記憶體、輸出與
資料映射，禁用額外檔案/網路權限。保存 script source、ID、version/hash、
設定及 deployment binding。使用者確認新版本後才遷移 activation。既有 Python
plugin 和租戶程式需要逐一遷移或留在獨立相容環境。OpenBar 的 Pine v5/v6
是限定子集，而且 `request.security` 的 lookahead 語意須與 Joseph
策略隔離。移植前檢查個別範例、外部指標與圖示的來源。
[Joseph 腳本 ADR](adr/0010-python-strategy-scripts.md) · [OpenBar Pine 支援範圍][openbar-readme]

**MCP 與交易。** 維持 Joseph MCP 的 tool schema、session、租戶、scope、
明確 user confirmation 及對應 HTTP API，選用能通過現有客戶端互通測試的
官方 Rust SDK 與協定版本。Market 保留受認證的 signal export。Execution
依序移植 paper/shadow、風控與 OMS，再遷 live adapters。保存 intent/preview、
kill switch、reduce-only、idempotency、outbox、未知 ACK reconciliation、
partial fills、audit chain、短期 arming/step-up、vault 金鑰與帳號隔離。
新行情產品以分析模式交付。對接 IBKR / SinoPac / Lighter 先驗證獨立授權
與 Rust 直連或官方介面。必需的非 Rust 運行元件明列為相容例外；需等功能
替代或產品裁決後才可宣告該路徑完成 Rust 化。Cathay 維持既有拒絕模式。
[信任邊界 ADR](adr/0002-public-private-trust-boundary.md) ·
[風控 ADR](adr/0006-mandatory-risk-gateway.md) · [Broker 現況](BROKERS.md)

## 實作順序與交付

每個階段的驗收都包含對應的 unit、integration 和 system tests。開始階段前
使用固定 checkout、匿名資料庫和帶版本的 fixtures 建 baseline。每個 PR 附
變更的 contract、來源紀錄、測試證據與回滾操作。

| 階段 | 變更與前置條件 | 合併或上線條件 |
| --- | --- | --- |
| 0. 基準與來源審查 | 固定本提案的三個 commit，核對 `f446765` 前後 source 和 authorship。列舊版端點、商品、資料庫、工作區、繪圖與腳本清單。把 fixture oracle 追溯到 Joseph 可用來源、官方規格或允許的 OpenBar 檔案。 | 合約/行為 baseline、測試總表、逐檔權利表和遷移 fixture 齊備。確認必須維持可編輯的繪圖種類、broker 及腳本行為。 |
| 1. 首個 Rust 垂直切片 | 建 Cargo workspace 與 contracts，實作 Binance spot/perp 歷史、WS、行情登入/授權與測試 deploy。保留既有 Next 前端和 Python execution。完成 Rust quotes → chart workspace 恢復 → reload 的切片。 | 同一 fixture 的 Rust/舊服務合約一致，斷線能回補。Rust UI spike 有 Canvas、鍵盤搜尋和大圖 benchmark。DB clone 跑 migration 和重試。 |
| 2. 替換 TradeX 與首批行情 | 完成首批 feed matrix、Rust 繪圖和工作區遷移，拆除 TradeX 引用、衍生內容與打包例外。既有 Market API 可暫用經審核的 Python 服務轉送 Rust feed 結果。圖表功能可先由 Rust/Wasm 元件嵌入舊 terminal。 | 逐在用功能有新路徑或已批准且可匯出的降級。歷史和訂閱比對通過。完成本文件 MIT 發布條件後才能出新版 MIT。 |
| 3. Rust Market 與 OpenBar 終端流程 | 切換 REST/WS、DB、熱圖、選股、研究/警報、工作區。新增權利已確認的第二批及第三批市場。逐步替換 Next 主路徑。 | 既有 DEMO/production read-only、tenant、workspace、MCP、告警與回放全流程通過。新市場逐來源驗收。Node build/runtime 從 production 交付移除。 |
| 4. Rust 腳本、MCP、SDK | 遷移 worker、內建腳本、快取、策略 activation；發布 candles Rust client / CLI，提供 NumPy 使用者相容出口（舊 SDK 為過渡套件，或經核准的選用 bindings）。遷移 MCP stdio/Streamable HTTP 及 connection 管理。 | 同版腳本與固定資料結果在定義的誤差內等價，租戶腳本遷移或相容安排可追溯。MCP 權限、取消、錯誤、重連及能力協商通過。 |
| 5. Rust Execution 與全端切換 | 以同 API 接入風控、OMS、vault、broker 和 private feeds。用 shadow read 與 paper 驗證既有執行，逐 account 切主。由 Rust 系統測試 harness 接手 Python `system-tests` 的 production stack 回歸。 | Mock、paper 和核准的 sandbox 通過才逐 venue 開啟。每個 production 必需程式均為 Rust 編譯產物。發布清單上每個例外均已退役、有經核准替代，或標明仍屬過渡。 |

### 資料切換與回滾

1. 從 production 備份建立匿名副本，記錄 SQLite/PostgreSQL schema、
   原始 ID、tenant、`source`/basis、告警 outbox、script version/hash、
   activation checkpoints、OMS sequence、account vault envelope 和
   audit chain head。可重跑的遷移按 table/key 統計數量與內容校驗。
2. Shadow 行情從同一允許來源比對相同 session、timeframe、basis 的
   closed bars、coverage、latest freshness、修訂及 API 延遲。Shadow
   execution 只讀資料及對歷史事件算結果，account 的實際 order writer
   維持唯一，市場 feed 與 browser 可按 cohort 切流量。
3. 以 dual-read、單一 writer 和向後可讀 schema 優先。切換 execution
   前暫停新增曝險，排空可安全完成的 outbox，保留未知 ACK 讓新主
   reconcile。檢查 open orders、positions、idempotency keys 和 audit
   head 後移交寫權。重新取得權限後才允許新單。
4. 回滾觸發點包括合約不符，未解釋的行情缺口或基準混合，重複 signal/
   order，audit 或 tenant 隔離異常。對不可逆的新 schema，先凍結寫入，
   從 checkpoint 匯回切換後的已確認事件並核對交易所現況再切回。以舊
   AGPL 發行物回滾時，使用該發行物的原有授權、notices 和對應 source。

## 測試計畫

### 測試責任

| 功能 | Unit tests | Integration tests | System tests |
| --- | --- | --- | --- |
| Providers 與商品 | 每 source 的 raw parser、錯誤碼、identity、alias、precision、limit、分頁、認證與 capability。至少一個成功及異常 fixture 對每種 wire schema。 | 本地 mock HTTP/WS 驗證歷史分頁、pong、重連和訂閱收尾。覆蓋 Binance/Bybit/MEXC 分市場、MEXC Protobuf、Deriv socket pool、Tq DIFF snapshot/patch 和 host 限流。 | 兩個 pane 同一商品共用一條訂閱，切換市場/週期會退訂，feed 掉線回補，UI 正確顯示原生、輪詢、延遲、需登入和市場休市。 |
| 時間、價格與 coverage | OHLCV aggregation、缺量、日曆、DST、CME RTH/ETH、CN 夜盤、午休/假日、Fugle/Alpaca 公司行動、revision、稀疏缺口。Property tests 驗排序、重複事件、decimal 解析及區間分割。 | 回放 provider fixtures 直到 CandleStore/API，驗重送、遲到更新、跨 epoch、basis cache invalidation、archive 與 seconds trades。Fake clock 驅動 stale、修復、fallback 與恢復。 | 從真實服務拓樸回放開盤與跨假日情境。往左分頁保持 viewport，各來源維持獨立 basis。恢復後同一條 confirmed bar 的策略訊號只送一次。 |
| Feed 權利和 failover | 產品／tenant／operation 的 entitlement 矩陣，source priority，限流、超時、可觀察錯誤與 redaction。 | Eastmoney/Tencent 各 host mock 及授權成功/不符切換，cache partition；WS/REST/CSV/MCP 使用同一授權判斷。 | 使用兩租戶，其中一方權限受限。驗 UI、匯出與腳本無越權；primary 不可用時顯示來源變更，策略仍鎖定選定 feed。 |
| UI、圖表與資料遷移 | 八圖型轉換、座標/scale、DPR、draw geometry、hit-test、undo/redo、split-tree 41 組版面、alias 與未知工具 round-trip。 | 真實 Wasm 元件＋模擬 API，驗同步、熱鍵、拖曳、空資料、圖表操作、caption、彈窗、儲存/重載；v1/v2 export 和圖片/table fixtures。 | Chromium/Firefox/WebKit 跑舊工作區匯入、編輯、回放、截圖、popout、跨頁重載、匯出再匯入。多 pane、寬窄畫面、鍵盤及 a11y 回歸。 |
| Scripts、MCP、警報 | built-in 指標 golden series、warmup/nulls、confirmed HTF、signal/dedupe、版本 hash、快取 key、SDK 序列化、MCP schema 與 scopes。 | Python/Rust worker 用同資料比對。Wasm guest 超時/超量、重入、取消、錯誤隔離、跨 tenant、快取 invalidation、alert outbox retry。MCP stdio/HTTP client contract。 | 建立 script → 預覽 → 回測 → 啟動 PAPER → 收線發訊號 → 風控 → OMS → audit。驗證 Live preview/DEMO、screener 任務取消、警報投遞和 session/token 撤銷。 |
| Execution、broker、儲存 | 風控限額、tick/lot/fee、idempotency、狀態機、reduce-only、簽名向量、vault 舊 envelope、audit hash、fail-closed。 | SQLite/PostgreSQL migration、unique constraint、CAS/transaction、vault 正反向互讀；mock broker 與 crypto 模擬部分成交、斷線、亂序、cancel/fill race、遺失 ACK。 | Docker 環境跑 paper/shadow、拒單、kill switch、step-up/revoke、重啟恢復、雙服務遷移與回滾演練。核准的 broker simulation/testnet 為獨立 job。 |
| 發行和負載 | 一致的時間/大小上限、CI schema parity、第三方 notices 生成驗證。 | 清空環境安裝/建置，檢查 SBOM、OCI、靜態產物、source archive；加壓 watcher、HTTP、WS ingest、慢 consumer 與 cancellation。 | Compose 對 production-like stack 做 cold-start、持續壓測、容器重啟、備份還原、回滾與 runtime dependency smoke。檢查 Release 下載物安裝、授權、觸發一次端到端行情與紙上交易。 |

### 既有測試與新測試對應

- **保住 baseline。** 以 Market 的 `tests/{unit,contract,integration,network}`、
  Execution 的 `tests/{unit,integration,chaos}`，Terminal 的 Vitest、
  `apps/web/e2e`、`e2e-fullstack`，及 `system-tests/` 建 coverage
  traceability。對每一種現行測試情境標記重用、移植、合併或經審核的淘汰。
  用獨立或允許來源重建 TradeX 衍生 fixtures 並驗相同行為。
- **Unit。** `cargo test --workspace --locked`，加 property tests 與
  replay golden fixtures。離線、固定 seed 與 fake clock。價格、數量、
  時間、identity、風控、OMS、遷移及安全邊界每個高風險 branch 都要有
  正負向案例，回報 Rust coverage 和未覆蓋分支。
- **Integration。** 用 Rust crate integration tests、可注入 HTTP/WS
  server 和 SQLite/PostgreSQL 容器測試。比對舊、新 service 的
  OpenAPI、AsyncAPI、JSON Schema、正常與錯誤 envelope。
  注入 partial response、401/429、timeout、亂序封包、stale data、程序重啟、
  backpressure、write conflict。Broker、外部通知及 credentials 預設用
  隔離 mock。Report 逐 provider、endpoint、DB backend 列通過率。
- **System。** 在 CI 啟動 production 同拓樸的三個服務，配 replay/mock
  fixtures，透過對外 HTTP/WS/MCP 和瀏覽器執行測試。Wasm、container、DB、
  Alert → Execution 以及 workspace/書籤/匯出全路徑都實際裝配。Playwright
  可以作獨立測試工具，Node runtime 限於測試環境。保留現有 Python
  system-test 流程作遷移基準，Rust harness 有等價案例後接手。
- **外部驗證。** CI 合併的硬性測試全部可離線重現。用自願提供的測試
  credentials 做定期唯讀 venue smoke、broker sandbox/紙上、服務商權利和
  可用性確認。每個啟用的 feed 都需有正常/異常案例的驗證記錄。
  Release evidence 明列未驗證的 credential path。

### 發布通過條件

- CI 跑 `cargo fmt --all -- --check`、
  `cargo clippy --workspace --all-targets -- -D warnings`、Cargo 測試及
  Rust/Wasm 各 production feature 組合的 build。Linux 容器與 Chromium/
  Firefox/WebKit browser tests 有記錄，兼容期間同時跑 Python/TS 的現有 checks。
- 逐案追蹤 unit、integration、system 的需求對應、測試名稱、結果和
  遺留項。故障注入、租戶隔離、live gate、single order writer、audit
  一致性、匯入/回滾等發布關鍵案例有穩定證據。Fixture 命中與 skip 原因可查。
- 在同硬體、相同 feed fixture 上測 baseline 和候選版的 cold chart
  load、pan/zoom p95、8-pane frame latency、WS lag、斷線恢復時間與
  RSS。階段 0 先固定 baseline 和允收差值。舊商品同來源的 confirmed
  candle、signal、order/audit 序列必須符合契約，畫面差異若屬配色或排版，
  以審核後的 screenshot baseline 驗收。
- release evidence 附 source/SBOM、測試、遷移校驗與實際回滾演練結果。
  發布分 cohort，持續查看缺口率、延遲、permission errors、告警/訂單
  重複、broker reconciliation lag。TradeX-free 和 Rust-only 各自驗其 checklist。

## MIT 發布條件

1. 每個現行檔案及出貨元件有來源和授權依據。Joseph 原先 MIT 的部分使用
   歷史原文 `licenses/MIT-joseph-original.txt`。後續新增/修改要查其來源與
   貢獻權利。對仍以 AGPL 發布且權利未釐清的內容，取得授權、替換或從該
   release 移出。移植到 Rust 後繼續追蹤原始來源的授權。
2. 收錄 OpenBar MIT 來源的每個移植模組記入 repo path、commit、copyright
   和修改。發行物附 MIT 原文與 `Copyright (c) 2026 margbug01`。
   凡保留的第三方元件依各自原授權收錄 notices。OpenBar 自帶 Go/MyGo 依賴
   以最終是否出貨為準。另查網站素材、市場資料、標誌與外部 Pine 範例。
   [OpenBar MIT][ob-license] · [MIT 條款](https://opensource.org/license/mit)
3. 對 source archive、Cargo/過渡 npm/Python 依賴、產出的 Wasm/JS、
   容器層及選用 image profiles 做 SBOM/內容稽核。檢查 TradeX runtime、
   snapshot、AGPL 衍生檔及前端 assets 皆已替換。重新核對 `LICENSE`、
   `NOTICE`、SPDX headers、package metadata、docs、授權頁與 OCI labels。
4. 老發行版、已發出的映像和對應原始碼依當時授權保留。MIT 標示用於通過
   這些條件的新版本。改授權前由維護者確認權利鏈及審查結果。
   [GNU Affero GPL v3 原文](../LICENSE) ·
   [GNU 授權 FAQ](https://www.gnu.org/licenses/gpl-faq.html)

## 第一個實作 PR

提交基準 fixture 和可執行的單一垂直切片。先建立最小 Cargo workspace
與 contract types，以 Binance spot `BTCUSDT` 和既有 perpetual fixture
為例，交付歷史、更新、斷線回補、資料來源顯示與 Rust 圖表 spike。
輸入從 [market contracts](../joseph-terminal/packages/contracts/schemas/market.schema.json)、
[現有 market router](../joseph-market-engine/src/joseph/api/routers/market.py)
及 OpenBar 的固定 `work/market/{binance,perp}.go` 推導。驗收包含
parser/merge unit tests、mock provider integration tests，以及 Docker
啟動後從 API 到瀏覽器顯示、重連與回補的 system test。合併前提交 source
provenance 表、baseline 與退出切片的設定。首個 PR 仍以現行授權發布。

[openbar]: https://github.com/margbug01/OpenBar/tree/ebf5d151c3c9501a674e501e0233f6f7eff8e4ac
[openbar-readme]: https://github.com/margbug01/OpenBar/blob/ebf5d151c3c9501a674e501e0233f6f7eff8e4ac/README.md
[ob-license]: https://github.com/margbug01/OpenBar/blob/ebf5d151c3c9501a674e501e0233f6f7eff8e4ac/LICENSE
[ob-market]: https://github.com/margbug01/OpenBar/blob/ebf5d151c3c9501a674e501e0233f6f7eff8e4ac/work/market/market.go
[ob-app]: https://github.com/margbug01/OpenBar/blob/ebf5d151c3c9501a674e501e0233f6f7eff8e4ac/work/app.go
[ob-layout]: https://github.com/margbug01/OpenBar/blob/ebf5d151c3c9501a674e501e0233f6f7eff8e4ac/work/layout.go
[ob-providers]: https://github.com/margbug01/OpenBar/tree/ebf5d151c3c9501a674e501e0233f6f7eff8e4ac/work/market
