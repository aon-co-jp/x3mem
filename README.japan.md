# x3mem

[English version](README.md)

Linux（VPS・サーバー・パソコン）向けの、メモリ圧縮とスマホ風「仮想メモリ拡張」です。Rust 製です（非同期処理、CPU ごとに tokio のワーカーが 1 つ）。
稼働状況ページ: https://easy-web.tokyo/x3mem

## できること、できないこと

x3mem は、圧縮スワップ（Linux の **zram**）をメモリ上に少しずつ追加します。上限は物理メモリの 2 倍で、公称値は RAM + 仮想 RAM = 最大 **RAM の 3 倍** です。実測した圧縮率が許す分だけ増やします。

物理メモリが増えるわけでは **ありません**。実際にどれだけ入るかは、データの圧縮率で決まります。

| 圧縮率 | 実効メモリ（初期設定） |
|---|---|
| 2 : 1 | RAM の約 1.4 倍 |
| 3 : 1 | RAM の約 1.7 倍 |
| 4 : 1 | RAM の約 2.1 倍 |
| 5 : 1 以上 | RAM の約 2.6 倍以上 |

上の数値には、既存のディスクスワップは含みません。圧縮済みや暗号化済みのデータには効果がありません。

## 必要な環境

- 完全仮想化または物理サーバー（KVM、Xen HVM、VMware など）。コンテナ（OpenVZ、LXC、Docker）では実行を拒否します。
- `zram` モジュールのある Linux と、`modprobe`、`mkswap`、`swapon`、`swapoff`
- systemd（`systemd-detect-virt` とユニットファイルに必要）

## インストール

```bash
cargo build --release
install -m 755 target/release/x3mem /usr/local/bin/x3mem
install -m 644 deploy/x3mem.service deploy/x3mem-daemon.service deploy/x3mem-web.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now x3mem.service x3mem-daemon.service x3mem-web.service
```

## コマンド

```bash
x3mem status                 # memory and swap
x3mem plan                   # dry run, changes nothing
x3mem apply                  # enable (root)
x3mem daemon                 # grow and shrink it as needed (root)
x3mem revert                 # disable and restore settings (root)
x3mem serve --port 8150      # status page on 127.0.0.1
x3mem doctor
x3mem vram list
x3mem vram serve --device <pci address> [--size-mib N]
x3mem hw                     # detected CPU and GPU
```

`plan` と `apply` のオプション: `--multiplier 1.5..4`（初期値 3）、`--limit-percent 10..75`（初期値 40）。 `--extend-percent 0..200`（既定 0）も指定できます。

## 仕組み

- `apply` は zram のチャンク（RAM の 4 分の 1）を 1 つ、スワップ優先度 100 で追加します。既存の zram デバイスとディスクスワップには触りません。ページは `lz4` で圧縮し、第 2 アルゴリズムに `zstd` を設定します。カーネルが再圧縮（`CONFIG_ZRAM_MULTI_COMP`）に非対応か `lz4` がない場合は、使えれば `zstd` のみを使います
- デーモンは 5 秒ごとに、既存のチャンクが 70% 埋まり、圧縮率が許せばチャンクを追加します。空になった追加分は削除します
- デーモンは 1 時間ごとに、前回の処理以降アクセスされていないページを `zstd` で再圧縮します。デーモンが動いていなければ、ページは `lz4` のままです
- `--limit-percent` は圧縮データに使う RAM の目安です。強制的な上限ではありません。デバイスに `mem_limit` を設定すると、上限に達したときにスワップの書き込みが失敗するためです（v1 の不具合）。超えた場合は拡張を止め、swappiness を下げます
- `vm.swappiness` と `vm.page-cluster` を変更します。元の値は `revert` で戻します

退避中のデータが空きメモリに収まらない場合、`revert` は実行を拒否します（`--force` で強制できます）。システムのシャットダウン中は、再起動が止まらないように x3mem 自身の swapoff を省略します。ただし systemd がスワップを解除することはあります。デバイスが一時的に使用中の場合、`revert` は再試行します。2 つの設定はデバイスを削除する前に元に戻すため、削除が失敗または中断しても戻った状態になります。デバイスが残った場合は、もう一度 `revert` を実行してください。x3mem が無効な場合、`revert` は何もせず正常終了します。

圧縮はカーネル内で CPU が行います。圧縮には GPU を使いません（下の実験的な VRAM スワップを参照）。カーネルの zram は CUDA で高速化できず、Linux には DirectX がありません。

## 安全対策

- ディスクスワップがない場合と、空きメモリが RAM の 10% 未満の場合、`apply` は実行を拒否します（`x3mem apply --force` で強制できます）
- 空きメモリが RAM の 10% 未満の間は、再圧縮を省略します
- 緊急停止: `/etc/x3mem.disable` を作るか、カーネルコマンドラインに `x3mem.disable` を追加すると、systemd ユニットは起動しません

## 稼働状況ページ

サーバー側で生成する HTML です。REST API も JavaScript も使わず、このページからは何も変更できません。`127.0.0.1` だけで待ち受けるので、パスの接頭辞を取り除くリバースプロキシ経由で公開してください。

導入前のメモリ状況を表示するには、`/etc/x3mem.before` にプレーンテキストで書いてください（誰でも読めるモード 644）。ページの「導入前 / Before x3mem」に表示されます。ファイルがなければ、この欄は出ません。

## 仮想メモリ（ディスク利用）

`--extend-percent N`（0〜200、既定は 0）を指定すると、圧縮に加えて、RAM の N % の大きさのスワップファイルを `/var/lib/x3mem/swapfile` に作ります。`200` なら RAM の 2 倍が追加されます。実体はディスクなので、RAM よりずっと低速です。ディスクスワップが一つもないシステムでは、`--force` を付けない限り `apply` は拒否します。

```bash
x3mem apply --extend-percent 200
swapon --show
```

```bash
# /etc/systemd/system/x3mem.service
ExecStart=/usr/local/bin/x3mem apply --extend-percent 200
```

## GPU メモリ（VRAM）スワップ（実験的機能）

初期状態では無効です。**ドライバーが結び付いていない** PCI ディスプレイデバイスのメモリ窓（BAR）をスワップとして使います。使えるのは BAR の大きさだけで、VRAM 全体とは限りません。

```bash
install -m 644 deploy/x3mem-vram.service /etc/systemd/system/
x3mem vram list
echo 'X3MEM_VRAM_DEVICE=0000:01:00.0' > /etc/x3mem-vram.env
systemctl daemon-reload
systemctl enable --now x3mem-vram
```

実際の GPU では未検証です。スワップ使用中に VRAM サーバーが強制終了されると、そこにページを持つプロセスは強制終了されます。GPU のないサーバーでは使えません。

### `x3mem-gpu`: GPUメモリ圧縮の実験 Ver2 (Windows / Android)

ユーザー空間の実験です。4 KiB ページを LZ4 で圧縮して GPU メモリ (CUDA または OpenCL) に置き、あふれた分はホスト RAM に置きます。OS のスワップでは**なく**、OS から見えるメモリは増えません。

Ver2 はマルチスレッドと非同期に対応しました。ページは並列に圧縮し、GPU は 1 つの専用スレッドが扱います。ストアは複数スレッドで共有でき、非同期コードからも使えます (`write_async` / `read_async`)。

```powershell
cargo build --release --bin x3mem-gpu
.\target\release\x3mem-gpu.exe bench --backend auto --mib 256 --multiplier 2 --threads 4
```

Windows 版インストーラー: `x3mem-gpu.exe` を `installer.exe` にコピーして実行します (`%LOCALAPPDATA%\Programs\x3mem` にインストール)。

`--mib 256 --multiplier 2` での実測 (すべてのデータを照合済み):

| MiB/s (書込 / 読込) | GeForce GT 730 | Mali-G68 MC4 |
|---|---|---|
| そのままコピー | 14639 / 183 | 2876 / 4961 |
| ゼロ (>100:1) | 726 / 728 | 344 / 412 |
| テキスト (2:1) | 273 / 343 | 152 / 232 |
| 混合 (2:1) | 293 / 351 | 181 / 235 |
| ランダム (1:1) | 290 / 342 | 176 / 243 |
| 書込+読込 1スレッド | 178 | 106 |
| 書込+読込 4スレッド | 554 | 323 |
| 書込+読込 非同期 (tokio) | 468 | 278 |

4 スレッドでの同時書込+読込は、1 スレッドの約 3 倍の速度です。ランダムデータは圧縮できず RAM にあふれます。また、圧縮を通す書き込みは、そのままのコピーよりかなり遅いままです。

## `x3mem-llm` (Ver3): 少し大きなローカル LLM 向けの CPU + GPU 配置 (実験的機能)

1 枚の GPU に収まらない GGUF モデル向けです。GGUF のヘッダーを読み、どの層・MoE エキスパートを GPU に置き、どれを CPU の RAM に残すかを決めて、[llama.cpp](https://github.com/ggml-org/llama.cpp) を対応するオプション (`-ot` / `-nkvo`、CPU だけの方が速い場合は `-ngl 0`) で実行します。

```powershell
cargo build --release --bin x3mem-llm
.\target\release\x3mem-llm.exe plan  model.gguf --vram 1700 --gpu-gbps 14
.\target\release\x3mem-llm.exe bench model.gguf --llama <llama.cpp dir> --vram 1700 --gpu-gbps 14
.\target\release\x3mem-llm.exe run   model.gguf --llama <llama.cpp dir> --vram 1700 --gpu-gbps 14
```

**`--gpu-gbps` (GPU のメモリ速度) と `--vram` (空き VRAM) は指定してください。** 初期値の 40 GB/s は実測していない仮定で、性能の低い GPU では誤りです。値が違うと、CPU だけより大幅に遅い配置になることがあります。自動取得する空き VRAM (`nvidia-smi`) は、llama.cpp の表示と異なる場合があります。

### 組み合わせた技術

- **CPU と GPU の異種混在配置**: KTransformers の考え方です (「DeepSeek を 1 枚の GPU で動かす、折りたたみのような名前の技術」は、これだと解釈しました。手がかりは曖昧です)。KTransformers のコードではなく、考え方を llama.cpp のオプションで表現したものです。
- **東芝の「疑似量子」計算**: 弾道型シミュレーテッド分岐 (Simulated Bifurcation) を自前で実装し、配置の探索に使います。東芝の製品 SQBM+ ではありません。
- **[open-cpu](https://github.com/aon-co-jp/open-cpu)**: CPU の機能の表示に使います。
- **open-directx、open-cuda、aruaru-llm**: `x3mem-llm` では**使っていません**。GPU の計算はすべて llama.cpp が行います。

### 実測

GeForce GT 730 (2 GB、Vulkan)、CPU 16 スレッド、llama.cpp b13708、`granite-3.1-1b-a400m-instruct` Q4_K_M (MoE、782 MiB)、ctx 4096、64 トークン、各 1 回 (ばらつきがあります)。単位は tokens/秒:

| `--gpu-gbps` / `--vram` | 選ばれた配置 | CPU のみ | x3mem の配置 | llama.cpp 自動 |
|---|---|---|---|---|
| 14 / 1700 | CPU のみ | 12.88 | 12.87 | 9.35 |
| 14 / 700 | CPU のみ | 12.12 | 12.51 | 10.21 |
| 100 / 1700 (楽観的すぎる値) | ほぼ GPU | 11.79 | 7.00 | 6.85 |
| 100 / 800 (楽観的すぎる値) | エキスパートを分割 (`-ot`) | 11.68 | 3.90 | 12.50 |

読み方: 生成した `-ot` の指定を llama.cpp は受け付けます。現実的な GPU 速度を指定すると、CPU のみが正しく選ばれます。**この機械では、CPU のみより速くなることは確認できていません。** より速い GPU での高速化と、通常より大きなモデルが動くことは**未検証**です。

## `x3mem-llm` Ver4: 実測して配置を選ぶ (`tune`)

Ver3 は GPU の速度を仮定値 (`--gpu-gbps 40`) で計画していたため、弱い GPU では外れ、GPU を使わない場合より遅くなることがありました。Ver4 は推定値を信用しません。`tune` は、CPU のみ、llama.cpp の自動配置、複数の x3mem の計画 (GPU 速度の仮定を変え、VRAM を全部または半分使う) を実機で実行し、上位 2 つを測り直して、最も速い引数を表示します。`run --tune` はその引数をそのまま使います。候補ごとに短い生成 1 回分の時間がかかります。

```sh
x3mem-llm tune model.gguf --llama /path/to/llama.cpp
x3mem-llm run  model.gguf --llama /path/to/llama.cpp --tune -- -p "Hello"
```

上と同じ GT 730 2 GB の機械とモデルで、初期設定のまま 2 回測った結果:

| | tokens/s (run 1) | tokens/s (run 2) |
|---|---|---|
| llama.cpp auto | 7.86 | 5.99 |
| x3mem plan (Ver3, default settings) | 7.37 | 9.19 |
| `tune` choice (CPU only, re-measured) | 12.57 | 12.62 |

この機械では `tune` の結果は Ver3 の初期計画より約 1.4〜1.7 倍速くなりました。CPU のみより速くは**なっていません**。このカードでは CPU のみが最速だと分かった、という結果です。より速い GPU で効果があるかは未検証です。

### 調査した技術と、ソフトウェアではできないこと

- [東芝 SQBM+](https://www.hokkaido-np.co.jp/article/1329533/) (シミュレーテッド分岐) と[富士通デジタルアニーラ](https://arxiv.org/pdf/1806.08815)は良い組み合わせを探す技術です。ここでは配置を選ぶことしかできず、VRAM や計算能力は増えません。この配置問題は小さな一列の問題で、厳密な動的計画法で最適解が出ます。
- DeepSeek: 「折りたたみ」という名前の技術は見つかりませんでした。["Parallel Folding"](https://arxiv.org/pdf/2603.07685) は NVIDIA Megatron Core の複数 GPU 学習の手法です。DeepSeek の [Engram](https://intelligibberish.com/articles/deepseek-engram-memory-architecture-bypass-gpu-restrictions/) はモデルの構造なので、既存の GGUF モデルには後から追加できません。
- [NTT IOWN](https://group.ntt/en/newsrelease/2026/03/02/260302a.html) は光ネットワークのハードウェアです。このリポジトリでは実装できません。
- オンライン 3D ゲームや DirectX / CUDA の処理は、このツールでは速くなりません。

## `x3mem-llm` Ver5: GPU の枚数を問わない対応、複数 CPU、電力上限

- GPU は `llama --list-devices` から検出します（メーカー・枚数を問わず、NVIDIA / AMD / Intel の混在も可）。取れない場合は `nvidia-smi` を使います。複数のバックエンドに現れる同じカードは 1 枚として数えます。
- `--device <a,b>` で llama.cpp のデバイスを選び（例 `Vulkan0,Vulkan2`）、`--vram <MiB,...>` で GPU ごとの空き VRAM、`--reserve <MiB>` で各 GPU に残す量（既定 300）を指定します。
- 全 CPU ソケットの物理コアを数え、NUMA ノードを検出し、llama.cpp がマップする前にモデルファイルを複数スレッドで先読みします。
- `x3mem-llm power` で電力状況を表示し、`power --restore` で保存した上限に戻します。`--power-limit <W>` は実行中だけ各 GPU を制限し、終了後に元へ戻します（管理者/root が必要）。

確認できた範囲の限界: 複数 GPU の処理は模擬のデバイス一覧でのみテストしました。実機は GeForce GT 730 (2 GB) 1 枚だけで、このカードは電力値を報告せず、速度向上も確認できていません。

## 対応する機器

| 機器 | 対応 |
|---|---|
| root 権限のある Linux の VPS・物理サーバー | 対応 |
| root 権限のある Linux パソコン | 対応 |
| root 権限のない共用レンタルサーバー | 非対応 |
| root 化済みの Android スマホ・タブレット | 実験的（実機未検証） |
| root 化していない Android、iPhone、iPad、Windows、macOS | 非対応 |

`x3mem doctor` を実行すると、その機器で x3mem が動くか、動かない場合は理由が分かります。読み取りだけを行います。

ゲームやローカル LLM では、使える容量は増えますが、速くはなりません。ゲームや LLM ランタイムから見える GPU メモリも増えません。

## 導入前と導入後（実際の VPS）

AlmaLinux 10、3 vCPU、RAM 1702 MB、GPU なし。値はその時点のもので、負荷により変わります。

| (MB) | RAM 使用 | RAM 利用可能 | スワップ合計 | スワップ使用 | スワップ空き |
|---|---|---|---|---|---|
| 導入前 | 786 | 916 | 2047 | 1728 | 319 |
| 圧縮のみ（100%） | 665 | 1037 | 4176 | 2029 | 2146 |
| 圧縮（3 倍）＋仮想メモリ 200% | 718 | 984 | 5879 | 2018 | 3860 |

導入前からあるディスクスワップはほぼ満杯で、圧縮を入れてもすぐには空きません。スワップファイルはディスクを約 3.3 GB 使います。

## Android（root 化済みの端末のみ）

x3mem はブートローダーの解除もデータの消去も行いません。**ブートローダーを解除すると、ほぼすべての端末で全データが消去されます**。ソフトウェアでは防げないため、解除手順は掲載しません。root 化していない端末では、メーカー標準の「RAM Plus」「メモリ拡張」を使ってください。

root 化済みの端末向けに、Magisk モジュールのひな形が `deploy/android/magisk` にあります。Android 用の実行ファイルは同梱していません。お使いの端末向けに `x3mem` をご自身でビルドし、`service.sh` と同じ場所に置いてください。`/data/adb/x3mem/disable` を作成すると起動しなくなります。実機では未検証です。

## スマホのバックアップ

### Android アプリ（APK）

[backup-v1.0 リリース](https://github.com/aon-co-jp/x3mem/releases/tag/backup-v1.0)から `x3mem-backup.apk` をダウンロードします（Android 8 以降、提供元不明アプリとして導入。権限は要求しません）。コピー専用で、ファイルの削除・改名・移動は一切しません。

1. バックアップするフォルダを追加します。Android 11 以降はストレージ直下と Download 直下を選べないため、DCIM、Pictures、Documents などを選んでください。
2. 1つの ZIP に保存（Google ドライブなど）、または 18MB ずつに分割して保存します。
3. 分割ファイルを Gmail や FTP アプリなどに共有します。結合方法は `RESTORE.txt` に書かれています。

保存先を変えて2部残してください。アプリ専用データ、SMS、連絡先は含まれません。自分でビルドする場合は `deploy/android/apk/build.sh` を使います。

### Termux スクリプト

`deploy/android/backup.sh` は root なしの Termux で動きます。コピーするだけで、何も削除せず、メールの自動送信もしません。

```sh
termux-setup-storage
pkg install rclone
rclone config
sh backup.sh cloud gdrive:phone-backup server:phone-backup
sh backup.sh archive
sh backup.sh mail DCIM/Camera
```

- `cloud`: 2 つの rclone リモート（例: Google ドライブと、SFTP/FTPS のレンタルサーバー）へコピーし、それぞれ照合します。
- `archive`: `Download/x3mem-backup` に SHA-256 付きの `tar.gz` を作ります。お使いの FTP アプリでアップロードできます（FTPS か SFTP を推奨）。
- `mail`: 圧縮して 18 MB ずつに分割し（`PART_MB` で変更可）、チェックサムと、復元手順を書いた `RESTORE.txt` を作ります。1 通に 1 つ添付して、自分宛てに送ってください。

制限: アプリ専用データ（チャット、ゲームのセーブ、認証アプリの鍵、銀行アプリ）、SMS、連絡先は**含まれません**。そのため「何も失われない」ことは保証できません。圧縮ファイルは暗号化されません。APK を含むと Gmail に拒否される可能性があります。大きなフォルダーは数百個に分割されるため、`mail` は小さくて大事なフォルダーに使ってください。Gmail と Google ドライブは容量もアカウントも共通なので、独立した二重化にはなりません。一度は復元して確認してください。実機と実際のメール送信では未検証です。

## ライセンス

Apache-2.0

## Windows のトレイアイコン: x3mem-tray (2026-12-28)
`x3mem-tray.exe`(ビルド: `cargo build --release --bin x3mem-tray`、`x3mem.exe` と同じ場所に置く)は、IME の近くのシステムトレイに常駐します。ツールチップとメニューに**実メモリー**と**仮想メモリー**(コミット上限のうちページファイル分)と空きを表示し、5 秒ごとに更新します。メニューで、候補(+4、+8、+16、+32、+64、+128、+256 GiB のうち最大未満のもの)、**最大**(RAM の 2 倍を追加、合計で RAM の 3 倍。x3mem の 256〜1048576 MiB の範囲内)、**元に戻す**、**終了**を選べます。選ぶと確認が出て、通常の管理者確認を経て `x3mem apply --add-mib N --confirm`(または `revert --confirm`)を実行します。反映は再起動のあと `x3mem verify`。トレイ自身はページファイルを書き換えません。**正直な限界**: 単体テスト4件は成功し Windows 向けのビルドも通りますが(`x86_64-pc-windows-gnu`)、実際の Windows 機ではまだ動かしていません。容量は自由入力ではなくメニューの選択式です。数字はディスク上のページファイルの量で、x3mem でメモリーが速くなるわけではありません。

### トレイ: 起動時の更新確認・インストール・アンインストール(2026-12-28)
- 起動のたびに、隣の `x3mem-update.exe`(既存の署名つき更新器: Ed25519署名・SHA-256・OS/CPU確認)を動かします。トレイ自身はダウンロードも実行もしません。更新器が無ければ何もしません。入れ替わるのは `x3mem.exe` で、トレイ自体は対象外です。
- メニュー: 「更新を確認」、「インストール」(トレイ・x3mem.exe・x3mem-update.exe・x3mem.pub を `%LOCALAPPDATA%\Programs\x3mem` にコピーし、ユーザー単位の自動起動を登録。確認あり)、そこから動かしているときは「アンインストール」(自動起動の削除と、名前のわかったファイルだけを削除、空なら資料フォルダも。確認あり)。ページファイルを追加していたら先に「元に戻す」を。
- 正直な限界: パス判定・コマンド行の安全性・削除一覧の単体テストはLinuxで通り、Windows向けビルドも通りますが、実機Windowsでは未実行です。更新には署名つき公開リリースが必要です。

### トレイ: 実メモリーと Windows のエディションで決まる最大値(2026-12-28)
- 実メモリーが8GB未満は実メモリーの2倍まで。8GB以上は最大128GB、64GB以上は最大256GB、128GB以上はエディションが許す範囲(CPU・マザーボード・OSが対応していれば512GB以上)。
- エディションの上限(レジストリから判定): Home 128GB、Pro・Education 2TB、Pro for Workstations・Enterprise 6TB。判定できないときは Home の上限。`x3mem apply` は6TB(6291456 MiB)まで受け付けます。
- 実機では未確認です。エディションの数字は Microsoft が公表する実メモリーの上限で、ページファイルの上限として使うのは持ち主の設計です。

### トレイ: 「LLMが載るか調べる」(2026-12-28)
- メニューの「LLMが載るか調べる」で、7B〜405B のモデル(4bit 量子化の大きさの目安+作業用10%)が、空き VRAM に載るか、VRAM+空き実メモリーに載るか、仮想メモリーを使えば載るか(遅い)、載らないかを表示します。載らないときは、この PC の上限の範囲で、追加すべき仮想メモリーの量も示します。
- 空き VRAM は、`nvidia-smi` があれば(最初の NVIDIA GPU)読み取ります。無ければ「不明」で、0 として数えます。
- 正直な限界: 目安であって実測ではありません。量子化の方式・実行ソフト・ほかに動いているもので、実際の数字は変わります。仮想メモリーでしか載らないモデルは、読み込めても遅くなります。Windows では、VRAM があふれたときの大きさは GPU ドライバーが管理し、x3mem からは設定できません(VRAM スワップ `x3mem vram` は Linux 専用の実験)。GPU と CPU の層の分け方は `x3mem-llm plan/tune` を使います。Windows の実機では未実行です。

#### 更新: スペックからのおすすめ(2026-12-28)
「LLMが載るか調べる」が、空き実メモリー・空き仮想メモリー・空き VRAM(`nvidia-smi`)・CPU のスレッド数と AVX2 を読み、おすすめを最大3つ(だんだん大きくなる順)示します: 快適(毎秒10トークン以上)、実用(毎秒1以上)、載る中で最大(とても遅いこともある)。全モデルの「載る/仮想メモリーが要る/載らない」と、足すべき仮想メモリーも出ます。
- 「仮想 VRAM」は Windows の共有 GPU メモリー(実メモリーの半分と推定)です。実メモリーの一部なので容量は増えません。参考表示のみです。
- 速度は仮定した帯域(VRAM 300 GB/s、CPU 側 20〜80 GB/s、AVX2 なしは半分、仮想メモリー 2 GB/s)からの概算で、実測ではありません。MoE は使う部分だけ読む前提です。モデルの大きさは 4bit の目安です。

## Apple Silicon(ユニファイドメモリー): `x3mem-mac`(2026-12-28)
調査で分かったこと(Web、2026年12月):
- CPU と GPU は 1 つのメモリーを共有するので、別の VRAM はなく、「仮想 VRAM」で容量が増えることもありません。GPU が固定(wired)できる量を macOS が制限していて、その上限が `iogpu.wired_limit_mb` です(0 = 既定。大きい Mac で約75%、例: 64 GiB なら 48 GiB)。`sudo sysctl iogpu.wired_limit_mb=N` で上げられますが、再起動で戻ります。Apple は公式に文書化していません。古い macOS は `debug.iogpu.wired_limit`(バイト)でした。macOS 用に 8〜16 GiB(16/24/32 GiB の Mac なら 5/6/8 GiB)を残すのが定説で、上げすぎるとスワップで遅くなります。アプリ側(LM Studio など)が低い値に抑える報告もあるので、アプリのログで確認してください。
- 速度はメモリー帯域で決まります。M4 Pro 273、M4 Max 410/546、M3 Ultra 819 GB/s(Apple の公称値)。macOS は SSD へ自動でスワップし(ページファイルの設定はありません)、多用するととても遅くなります。
`x3mem-mac`(読み取り専用)は `hw.memsize`・`machdep.cpu.brand_string`・`iogpu.wired_limit_mb`・`vm_stat` を読み、Windows 版トレイと同じ判定とおすすめ3つを、統合メモリーを1回だけ数えて出し、おすすめの `sysctl` 行を表示します。何も変更しません。`--limit-mb N` で、上限を上げたときの結果を試せます。
正直な限界: 判定ロジックは Linux で単体テスト済みですが、`x3mem-mac` を実際の Mac では動かしていません(ここには Mac も Apple 向けビルド環境もありません)。既定上限の値とチップ別の帯域は、推定値/公称ピークで、実際の速度はそれより低くなります。

### `x3mem-mac --apply`(2026-12-28)
`x3mem-mac --apply <MiB|recommended> --confirm` は `sudo sysctl iogpu.wired_limit_mb=N` を実行し、大きいモデルを GPU 用に固定できるようにします。`--apply 0 --confirm` で既定に戻ります。値は先に検査します(メモリーの半分以上、全体から予約分を引いた値以下)。`--confirm` なしでは、実行する内容を表示するだけです。再起動で戻ります。同じメモリーの中で GPU の取り分を増やすだけで、メモリーは増えません。スワップが増えれば遅くなります。検査は単体テスト済みですが、sysctl の実行は実際の Mac では未実行です。open-cpu は依存にしていません(x3mem には独自の CPU 検出があります)。

### 全 OS: 仮想メモリーでできること(2026-12-28)
`x3mem-fit`(Linux、読み取り専用)は、/proc/meminfo と nvidia-smi から同じ判定を出し、その OS 向けの助言を表示します。`x3mem-fit --platform windows|macos|linux|android|ios` で助言だけも見られます。要点:
- Windows: ページファイルを増やす(x3mem-tray / x3mem apply)。macOS: スワップは自動、GPU の取り分は `x3mem-mac --apply` で上げる。Linux: swap か zram を足す(root が必要)。
- Android: 一般にはユーザー設定で変えられません(一部機種のメーカー独自「RAM 拡張」、root があれば zram/swap)。x3mem は未対応です。iPhone/iPad: スワップがなく、ユーザーが変える方法もありません。上限を上げるには開発者の「増加したメモリー上限」の権限が要るので、小さいモデルを選んでください。
- 仮想メモリーを増やすと大きいモデルを読み込めますが、ディスクに載った分は遅く、GPU メモリーは増えません。ここでは Linux 上で `x3mem-fit` を実行して確認しました。Windows/macOS は実機未確認、スマホは助言のみです。open-cpu は依存にしていません。

## どの機器で仮想メモリーを変えられるか: `x3mem-guide`(2026-12-28)
`x3mem-guide <windows|linux|mac|android|ios|ipad>` で、できること・できないことを表示します。要約: Windows(ページファイル)・Linux(zram/スワップ)・Mac(GPU の固定上限)は、ツールで変えられます。Android は標準では zRAM のみで、機種により設定画面から増やせます(Samsung の RAM Plus、Xiaomi のメモリー拡張)。それ以外は root が必要で、重みは圧縮が効きにくいです。iPhone/iPad はディスクへのスワップがなく、ユーザーが変えられる設定もありません。アプリ開発者側の権限だけがアプリごとの上限を上げ、効果は機種で違います。x3mem では Android/iOS は変更できません。大きいモデルが動くことを保証するものではなく、メモリーがストレージにあふれると遅くなります。

### すべての環境で何が変えられるか(2026-12-28)
`x3mem-guide` / `x3mem-fit --platform <windows|linux|macos|unix|hpc|android|ios>` が、環境ごとに「モデルが使えるメモリーを増やせるか」を説明します。Windows(ページファイル)、Linux(zram/スワップ、root)、macOS(`x3mem-mac --apply` で GPU の上限)、そのほかの Unix(swapon、root)は変えられます。共有のスパコン(スケジューラーで大きいノードを要求)、Android(メーカーの「RAM 拡張」か root のみ)、iPhone/iPad(スワップなし。開発者側の権限のみ)は、x3mem では変えられません。仮想メモリーを増やすと大きいモデルを読み込める可能性が出ますが、ディスクに載った分は遅く、動く保証ではありません。ここで実行したのは Linux 用ツールと Windows 用トレイだけで、スマホ・Mac・クラスターでは動かしていません。open-cpu は依存にしていません。

### メモリーマップドファイル(`src/memfiles.rs`、`x3mem-diskbench`)(2026-12-28)
Nim の `std/memfiles`(Web 検索で見つけたもの)に当たる Rust 版です。ファイルをバイト列のように割り当て、OS が SSD/HDD から必要な分だけ、バッファへのコピーなしで読み込みます。`MemFile::open`、`advise(Sequential|Random)`、`prefetch(start, len)`(Unix のみ。Windows では何もしません)。`x3mem-diskbench FILE` は、通常の読み込み・mmap の順番読み・mmap の 4 KiB ランダム読みの速さを測ります。
正直な限界: mmap はディスクそのものを速くはしません。コピーをなくし、OS の先読みを使えるだけで、キャッシュにないページへのランダムアクセスは SSD/HDD を待ちます。ここで実行した試験は Linux の VM 上の 512 MiB のファイルだけで、出た数字(GB/s)は OS のキャッシュの速さで、ディスクの速さではありません。コードが動くことの確認にしかなりません。数字を使う前に、空きメモリーより大きいファイルで、あなたの PC で測ってください。
移植の範囲(2026-12-28): 読み取り専用の `MemFile` のほかに、`MemFileMut` が Nim の読み書き open・`newFileSize`(作成/切り詰め)・`flush`・`resize` を、`lines()` が `memSlices`/`lines`(`\n` で分割、末尾の `\r` を除く)を、`open_range` がオフセット・サイズ指定の割り当てを移植しています。未移植: 生のハンドルに対する `mapMem`/`unmapMem` と、上記以外の open のフラグ。Linux でのみ試験済み(7件)です。

### すべての OS での memfiles と、ユニファイドメモリー(2026-12-28)
- Linux・macOS・FreeBSD などの Unix: `MemFile::advise(Sequential|Random)` と `prefetch` は `madvise`(`SEQUENTIAL`/`RANDOM`/`WILLNEED`)を使います。
- Windows 8 以降: `prefetch` は `PrefetchVirtualMemory`(大きな読み出しを同時に発行)を使います。メモリー管理が無視したり一部だけ実行したりすることもある、強いヒントです。Windows には割り当て単位の順番/ランダムの指定がないので、`advise` は何もしません。
- 未対応: Android と iOS は、ビルドも実行もしていません(mmap と `madvise` は存在しますが、試験していません)。スマホではアプリごとのメモリー上限が、割り当てたページにも効きます。
- Apple のユニファイドメモリー: CPU と GPU が同じメモリーを使うので、割り当てたモデルのファイルは、コピーなしで CPU から届きます。mmap の領域を Metal のバッファ(`newBufferWithBytesNoCopy`、共有モード)として包むと、Metal がすべてのページを実体化するため、GPU で使うと要求時読み込みのままにならず、固定(wired)メモリーが割り当てた大きさの分だけ増える、という報告があります。モデルがその分だけ GPU の上限を使う前提にしてください。ここでは試していません。
- 試験: Linux の単体テストだけです。Windows 向けはビルドが通りました。Windows・macOS・スマホ・クラスターでは何も実行していません。

### メモリーより大きいモデルの層ストリーミング: `src/spill.rs`(2026-12-28)
調査した設計のいいとこ取りを、Rust で再実装しました(考え方だけで、コードは写していません)。層を SSD から流す(ssd-llm)、いまの層を計算している間に次の層を先読みする、指定した層(埋め込みなど)は固定する、メモリーの予算を超えたら最近使っていない層を手放す、ファイルは `SEQUENTIAL`/`WILLNEED` で割り当てる(llama.cpp 方式)、Windows の先読みは `PrefetchVirtualMemory`。`Planner` は純粋な判断ロジック(予算を超えない、いまと次の層は手放さない、固定層は手放さない、次のトークンへ戻る)で、`Streamer` がそれを `MemFile` に適用します。層ごとのバイト範囲は、モデルファイル自身の索引(GGUF/safetensors など)から取りますが、このモジュールはまだそれを読みません。Linux で単体テスト済み(ライブラリのテスト22件)で、実際のモデルでの時間測定はしていないので、速さの主張はありません。Apple の GPU の注意点は前の節のとおりです(mmap したメモリーを Metal のバッファにすると、全ページが実体化されます)。
