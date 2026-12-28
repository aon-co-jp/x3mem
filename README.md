# x3mem

[日本語版はこちら](README.japan.md)

Compressed memory and smartphone-style "virtual RAM" for Linux (VPS, servers, PCs), written in Rust (async, one tokio worker per CPU).
Live status page: https://easy-web.tokyo/x3mem

## What it does, and what it does not

x3mem adds compressed swap in RAM (Linux **zram**) in small chunks, up to twice the physical memory, so nominal memory can reach RAM + virtual RAM = **3 × RAM**. It grows only as far as the measured compression ratio justifies.

It does **not** add physical memory. How much really fits depends on how well your data compresses:

| Compression ratio | Effective memory (default settings) |
|---|---|
| 2 : 1 | about 1.4 × RAM |
| 3 : 1 | about 1.7 × RAM |
| 4 : 1 | about 2.1 × RAM |
| 5 : 1 or better | about 2.6 × RAM or more |

These figures exclude any disk swap you already have. Already-compressed or encrypted data gains nothing.

## Requirements

- A full virtual machine or physical host (KVM, Xen HVM, VMware, ...). Containers (OpenVZ, LXC, Docker) are refused.
- Linux with the `zram` module, plus `modprobe`, `mkswap`, `swapon` and `swapoff`
- systemd (for `systemd-detect-virt` and the unit files)

## Install

```bash
cargo build --release
install -m 755 target/release/x3mem /usr/local/bin/x3mem
install -m 644 deploy/x3mem.service deploy/x3mem-daemon.service deploy/x3mem-web.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now x3mem.service x3mem-daemon.service x3mem-web.service
```

## Commands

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

Options for `plan` and `apply`: `--multiplier 1.5..4` (default 3), `--limit-percent 10..75` (default 40), and `--extend-percent 0..200` (default 0).

## How it works

- `apply` adds one zram chunk (a quarter of RAM) with swap priority 100. Existing zram devices and disk swap are left alone. Pages are compressed with `lz4`, with `zstd` set as the secondary algorithm; if the kernel has no recompression support (`CONFIG_ZRAM_MULTI_COMP`) or no `lz4`, `zstd` alone is used when available
- Every 5 seconds the daemon adds a chunk when the existing ones are 70% full and the ratio allows it, and removes empty extra chunks
- Every hour the daemon recompresses with `zstd` the pages that were not accessed since the previous pass. Without the daemon, pages stay in `lz4`
- `--limit-percent` is the RAM budget for compressed data. It is a soft limit: no per-device `mem_limit` is set, because hitting it makes swap writes fail (the v1 bug). Over budget, growth stops and swappiness is lowered
- `vm.swappiness` and `vm.page-cluster` are changed; `revert` restores the previous values

`revert` refuses to run when the swapped data would not fit in the available RAM (`--force` overrides this). While the system is shutting down, x3mem skips its own swapoff to avoid stalling the reboot; systemd may still deactivate the swap itself. `revert` retries while a device is briefly busy. It restores both settings before removing the devices, so they are back even if removal fails or is interrupted; run `revert` again to remove any device that is left. When x3mem is not active, `revert` does nothing and succeeds.

Compression runs on the CPUs inside the kernel. GPUs are not used for compression (see the experimental VRAM swap below): CUDA cannot accelerate kernel zram, and Linux has no DirectX.

## Safety

- `apply` refuses when there is no disk swap or less than 10% of RAM is available (`x3mem apply --force` overrides this)
- Recompression is skipped while less than 10% of RAM is available
- Emergency off switch: create `/etc/x3mem.disable`, or add `x3mem.disable` to the kernel command line, and the systemd units will not start

## Status page

The page is server-rendered HTML: no REST API, no JavaScript, and nothing can be changed through it. It listens on `127.0.0.1` only; publish it through a reverse proxy that strips the path prefix.

To show the memory status from before installation, write it as plain text to `/etc/x3mem.before` (world-readable, mode 644). The page shows it under "導入前 / Before x3mem"; without the file the section is omitted.

## Virtual memory (disk-backed)

`--extend-percent N` (0-200, default 0) adds a swap file at `/var/lib/x3mem/swapfile`, N percent of RAM, on top of compression. `200` adds twice the RAM size. It is real disk space, so it is much slower than RAM. `apply` refuses on a system with no existing disk swap unless you add `--force`.

```bash
x3mem apply --extend-percent 200
swapon --show
```

```bash
# /etc/systemd/system/x3mem.service
ExecStart=/usr/local/bin/x3mem apply --extend-percent 200
```

## GPU memory (VRAM) swap — experimental

Off by default. It can use the memory window (BAR) of a PCI display device that has **no driver bound**, as swap. Only the BAR size is usable, not necessarily all VRAM.

```bash
install -m 644 deploy/x3mem-vram.service /etc/systemd/system/
x3mem vram list
echo 'X3MEM_VRAM_DEVICE=0000:01:00.0' > /etc/x3mem-vram.env
systemctl daemon-reload
systemctl enable --now x3mem-vram
```

Not verified on a real GPU. If the VRAM server is killed while the swap is in use, processes holding pages there are killed. A server without a GPU cannot use this.

### `x3mem-gpu`: compressed GPU memory experiment, Ver2 (Windows / Android)

A userspace experiment: 4 KiB pages are LZ4-compressed and kept in GPU memory (CUDA or OpenCL), with overflow to host RAM. It is **not** system swap and does not enlarge the memory the OS sees.

Ver2 is multithreaded and asynchronous: pages are compressed in parallel, one thread owns the GPU, and the store can be shared between threads or used from async code (`write_async` / `read_async`).

```powershell
cargo build --release --bin x3mem-gpu
.\target\release\x3mem-gpu.exe bench --backend auto --mib 256 --multiplier 2 --threads 4
```

Windows installer: copy `x3mem-gpu.exe` to `installer.exe` and run it (installs to `%LOCALAPPDATA%\Programs\x3mem`).

Measured with `--mib 256 --multiplier 2` (all data verified):

| MiB/s (write / read) | GeForce GT 730 | Mali-G68 MC4 |
|---|---|---|
| raw copy | 14639 / 183 | 2876 / 4961 |
| zero (>100:1) | 726 / 728 | 344 / 412 |
| text (2:1) | 273 / 343 | 152 / 232 |
| mixed (2:1) | 293 / 351 | 181 / 235 |
| random (1:1) | 290 / 342 | 176 / 243 |
| write+read, 1 thread | 178 | 106 |
| write+read, 4 threads | 554 | 323 |
| write+read, async (tokio) | 468 | 278 |

With 4 threads, concurrent write+read is about 3x faster than with 1. Random data does not compress and spills to RAM, and all compressed paths remain much slower than a raw copy write.

## `x3mem-llm` (Ver3): CPU + GPU placement for larger local LLMs — experimental

For GGUF models that do not fit in one GPU. It reads the GGUF header, decides which layers and MoE experts go to the GPU and which stay in CPU RAM, and runs [llama.cpp](https://github.com/ggml-org/llama.cpp) with the matching options (`-ot` / `-nkvo`, or `-ngl 0` when the CPU alone is faster).

```powershell
cargo build --release --bin x3mem-llm
.\target\release\x3mem-llm.exe plan  model.gguf --vram 1700 --gpu-gbps 14
.\target\release\x3mem-llm.exe bench model.gguf --llama <llama.cpp dir> --vram 1700 --gpu-gbps 14
.\target\release\x3mem-llm.exe run   model.gguf --llama <llama.cpp dir> --vram 1700 --gpu-gbps 14
```

**Set `--gpu-gbps` (your GPU memory speed) and `--vram` (free VRAM).** The default of 40 GB/s is an unmeasured assumption and is wrong for weak GPUs; a wrong value can make the plan much slower than CPU only. Auto-detected free VRAM (`nvidia-smi`) can differ from what llama.cpp reports.

### What is combined

- **Heterogeneous CPU/GPU placement**: the idea behind KTransformers (our reading of the "folding-like name" technology used to run DeepSeek on a single GPU; the description was vague). This is not KTransformers code, only the idea expressed through llama.cpp options.
- **Toshiba "quantum-inspired" computing**: our own implementation of ballistic Simulated Bifurcation, used for the placement search. It is not Toshiba's SQBM+ product.
- **[open-cpu](https://github.com/aon-co-jp/open-cpu)**: used to report the CPU features.
- **open-directx, open-cuda, aruaru-llm**: **not used** by `x3mem-llm`. GPU computation is done entirely by llama.cpp.

### Measured

GeForce GT 730 (2 GB, Vulkan), 16 CPU threads, llama.cpp b13708, `granite-3.1-1b-a400m-instruct` Q4_K_M (MoE, 782 MiB), ctx 4096, 64 tokens, one run each (expect noise). Tokens per second:

| `--gpu-gbps` / `--vram` | plan chosen | CPU only | x3mem plan | llama.cpp auto |
|---|---|---|---|---|
| 14 / 1700 | CPU only | 12.88 | 12.87 | 9.35 |
| 14 / 700 | CPU only | 12.12 | 12.51 | 10.21 |
| 100 / 1700 (too optimistic) | mostly GPU | 11.79 | 7.00 | 6.85 |
| 100 / 800 (too optimistic) | split experts (`-ot`) | 11.68 | 3.90 | 12.50 |

Read this as follows: llama.cpp accepts the generated `-ot` rules, and with a realistic GPU speed the tool correctly picks CPU only. **No speedup over CPU only was demonstrated on this machine.** A speedup on a faster GPU, and running models larger than you otherwise could, are **unverified**.

## `x3mem-llm` Ver4: measured placement (`tune`)

Ver3 planned from an assumed GPU speed (`--gpu-gbps 40`), which was wrong for a weak GPU: the plan was slower than not using the GPU at all. Ver4 does not trust the estimate. `tune` runs CPU only, llama.cpp auto, and several x3mem plans (different assumed GPU speeds, all or half of the VRAM) on your machine, re-times the best two, and prints the fastest arguments. `run --tune` uses them directly. It costs one short generation per candidate.

```sh
x3mem-llm tune model.gguf --llama /path/to/llama.cpp
x3mem-llm run  model.gguf --llama /path/to/llama.cpp --tune -- -p "Hello"
```

Measured on the same GT 730 2 GB machine and model as above, default options, two separate runs:

| | tokens/s (run 1) | tokens/s (run 2) |
|---|---|---|
| llama.cpp auto | 7.86 | 5.99 |
| x3mem plan (Ver3, default settings) | 7.37 | 9.19 |
| `tune` choice (CPU only, re-measured) | 12.57 | 12.62 |

So `tune` was about 1.4-1.7x faster than the Ver3 default plan here. It did **not** beat plain CPU only: it found that CPU only is fastest on this card. A gain on a faster GPU is unverified.

### What was researched, and what software cannot do

- [Toshiba SQBM+](https://www.hokkaido-np.co.jp/article/1329533/) (Simulated Bifurcation) and [Fujitsu Digital Annealer](https://arxiv.org/pdf/1806.08815) search for good combinations. Here they can only choose a placement; they cannot add VRAM or compute. This placement problem is a small chain that exact dynamic programming already solves optimally.
- DeepSeek: no technique called "folding" was found. ["Parallel Folding"](https://arxiv.org/pdf/2603.07685) is NVIDIA Megatron Core's multi-GPU training method. DeepSeek's [Engram](https://intelligibberish.com/articles/deepseek-engram-memory-architecture-bypass-gpu-restrictions/) is a model architecture, so it cannot be added to an existing GGUF model.
- [NTT IOWN](https://group.ntt/en/newsrelease/2026/03/02/260302a.html) is optical network hardware. It cannot be implemented in this repository.
- Online 3D games and DirectX/CUDA workloads are not accelerated by this tool.

## `x3mem-llm` Ver5: any number of GPUs, multi-CPU, power limits

- GPUs are detected from `llama --list-devices` (any vendor and any count, mixed NVIDIA / AMD / Intel included), falling back to `nvidia-smi`. A card exposed by several backends is counted once.
- `--device <a,b>` selects llama.cpp devices (e.g. `Vulkan0,Vulkan2`), `--vram <MiB,...>` sets free VRAM per GPU, `--reserve <MiB>` keeps memory free on each GPU (default 300).
- Physical cores are counted across all CPU sockets, NUMA nodes are detected, and the model file is pre-read by multiple threads before llama.cpp maps it.
- `x3mem-llm power` shows each GPU's power status, `power --restore` puts back saved limits, and `--power-limit <W>` caps each GPU while llama.cpp runs. Changing limits needs administrator/root; the previous limits are restored afterwards.

Limits of what has been verified: multi-GPU handling was tested only with simulated device lists. The only real card available was a GeForce GT 730 (2 GB), which reports no power values, and no speed gain has been demonstrated.

## Supported devices

| Device | Support |
|---|---|
| Linux VPS or physical server with root | Yes |
| Linux PC with root | Yes |
| Shared rental server without root | No |
| Android phone or tablet, already rooted | Experimental, not verified on a real device |
| Android without root, iPhone, iPad, Windows, macOS | No |

Run `x3mem doctor` to see whether this machine can run x3mem and why not. It only reads.

Games and local LLMs get more usable capacity, not more speed. x3mem does not increase GPU memory seen by games or LLM runtimes.

## Before and after (a real VPS)

AlmaLinux 10, 3 vCPU, 1702 MB RAM, no GPU. Values are snapshots and change with load.

| (MB) | RAM used | RAM available | swap total | swap used | swap free |
|---|---|---|---|---|---|
| Before x3mem | 786 | 916 | 2047 | 1728 | 319 |
| Compression only (100%) | 665 | 1037 | 4176 | 2029 | 2146 |
| Compression (3x) + virtual memory 200% | 718 | 984 | 5879 | 2018 | 3860 |

The disk swap that existed before is almost full, and compression does not empty it at once. The swap file takes about 3.3 GB of disk.

## Android (already-rooted devices only)

x3mem never unlocks a bootloader and never wipes data. **Unlocking a bootloader erases all data on almost every device**, and no software can prevent that, so no unlock procedure is given here. If your phone is not rooted, use the vendor's built-in "RAM Plus" / "memory extension" setting.

For rooted devices, a Magisk module skeleton is in `deploy/android/magisk`. No Android binary is shipped: build `x3mem` for your device yourself and place it next to `service.sh`. Create `/data/adb/x3mem/disable` to stop it from starting. Not verified on a real device.

## Phone backup

### Android app (APK)

Download `x3mem-backup.apk` from the [backup-v1.0 release](https://github.com/aon-co-jp/x3mem/releases/tag/backup-v1.0) (Android 8 or later, sideload; no permissions requested). It only copies: it never deletes, renames or moves your files.

1. Add the folders to back up. Android 11+ does not allow picking the storage root or the Download root, so pick folders such as DCIM, Pictures or Documents.
2. Save as one ZIP (for example to Google Drive), or split into 18 MB parts.
3. Share the parts with Gmail, an FTP app and so on. `RESTORE.txt` explains how to join them.

Keep two copies in different places. App-private data, SMS and contacts are not included. Build it yourself with `deploy/android/apk/build.sh`.

### Termux script

`deploy/android/backup.sh` runs in Termux without root. It only copies; it deletes nothing and sends no mail by itself.

```sh
termux-setup-storage
pkg install rclone
rclone config
sh backup.sh cloud gdrive:phone-backup server:phone-backup
sh backup.sh archive
sh backup.sh mail DCIM/Camera
```

- `cloud`: copies to two rclone remotes (for example Google Drive and a rental server over SFTP/FTPS) and checks each copy.
- `archive`: makes a `tar.gz` with SHA-256 in `Download/x3mem-backup`, to upload with any FTP app (prefer FTPS or SFTP).
- `mail`: compresses and splits into 18 MB parts (`PART_MB` changes it) with checksums and restore steps in `RESTORE.txt`. Attach one part per mail and send it to yourself.

Limits: app-private data (chats, game saves, authenticator keys, banking apps), SMS and contacts are **not** included, so this cannot guarantee that nothing is ever lost. Archives are not encrypted. Gmail may block archives that contain APK files. Large folders make hundreds of parts, so use `mail` for small important folders. Gmail and Google Drive share one quota and one account, so they are not two independent copies. Restore once to check. Not verified on a real phone or with real mail sending.

## License

Apache-2.0

## Windows tray icon: x3mem-tray (2026-12-28)
`x3mem-tray.exe` (build: `cargo build --release --bin x3mem-tray`, put it next to `x3mem.exe`) sits in the system tray near the IME. The tooltip and menu show **real memory** and **virtual memory** (page-file part of the commit limit) with free sizes, refreshed every 5 s. The menu offers presets (+4, +8, +16, +32, +64, +128, +256 GiB, only those below the maximum), **Maximum** (2 x RAM extra, i.e. 3 x RAM in total, within x3mem's 256..1048576 MiB), **Revert**, and **Quit**. A choice asks for confirmation, then runs `x3mem apply --add-mib N --confirm` (or `revert --confirm`) through the normal administrator prompt; reboot, then `x3mem verify`. The tray never edits the page file itself. **Honest limits**: unit tests (4) pass and the Windows build compiles (`x86_64-pc-windows-gnu`), but it has not been run on real Windows hardware yet; sizes are menu choices, not a free-form box; the figures describe disk-backed page file, so x3mem still does not make memory faster.

### Tray: auto update check, install, uninstall (2026-12-28)
- At every start the tray runs the sibling `x3mem-update.exe` (the existing signed updater: Ed25519 signature, SHA-256, OS/CPU/ABI check). The tray downloads and runs nothing itself; it does nothing if the updater is absent. The updater replaces `x3mem.exe`, not the tray.
- Menu: "Check for updates", "Install" (copies the tray, x3mem.exe, x3mem-update.exe, x3mem.pub to `%LOCALAPPDATA%\Programs\x3mem` and adds a per-user Run entry; after confirmation) or, when running from there, "Uninstall" (removes autostart and only the named files, then the folder if empty; after confirmation). Run "Revert" first if you added a page file.
- Honest limits: unit tests (path detection, command-line safety, delete list) pass on Linux and the Windows build compiles, but it has not been run on real Windows. Updates need a published signed release.

### Tray: page-file maximum by RAM and Windows edition (2026-12-28)
- Installed RAM under 8 GiB: up to 2 x RAM. 8 GiB or more: up to 128 GiB. 64 GiB or more: up to 256 GiB. 128 GiB or more: up to what the edition allows (512 GiB and above, if CPU, board and OS support it).
- Edition caps (read from the registry): Home 128 GiB, Pro/Education 2 TiB, Pro for Workstations/Enterprise 6 TiB; unknown editions get the Home limit. `x3mem apply` now accepts up to 6 TiB (6291456 MiB).
- Not verified on hardware; the edition limits are the figures given by the owner, these are the Microsoft physical-RAM limits per edition, used here as the page-file cap by the owner's design.

### Tray: "Will my LLM fit?" (2026-12-28)
- Menu item "LLMが載るか調べる / Will my LLM fit?" shows, for 7B to 405B models (rough 4-bit sizes, plus 10 % working space), whether each fits in free VRAM, in VRAM + free RAM, only with the page file (slow), or not at all, and how much page file to add (within this PC's maximum).
- Free VRAM is read with `nvidia-smi` when it is installed (first NVIDIA GPU); otherwise it is reported as unknown and counted as 0.
- Honest limits: a rough guide, not a measurement. Quantisation, runtime and other running programs change the real numbers. A model that fits only with the page file loads but runs slowly. On Windows the VRAM overflow size is managed by the GPU driver and cannot be set by x3mem; VRAM swap (`x3mem vram`) is a Linux-only experiment. For layer placement between GPU and CPU use `x3mem-llm plan/tune`. Not run on real Windows hardware yet.

#### Update: spec-based recommendation (2026-12-28)
"Will my LLM fit?" now reads free RAM, free page file, free VRAM (`nvidia-smi`), the CPU thread count and AVX2, and recommends up to three models, each larger than the one before: comfortable (>= 10 tokens/s), usable (>= 1), and the largest that fits at all (maybe very slow). Every model is also listed with fit/needs-page-file/too-big and the page file to add.
- "Virtual VRAM" = Windows shared GPU memory, estimated as half of RAM. It is part of RAM, so it adds no capacity; it is shown for information only.
- The report also shows whether the CPU has AVX-512 (detected with the standard library; shown for information, not used in the speed estimate). Speed is an estimate from assumed bandwidths (VRAM 300 GB/s, CPU RAM 20-80 GB/s from thread count, halved without AVX2, page file 2 GB/s). MoE models are counted as reading only their active experts. Not measured; model sizes are rough 4-bit figures.

## Apple Silicon (unified memory): `x3mem-mac` (2026-12-28)
What the research found (web, Dec 2026):
- CPU and GPU share one memory pool, so there is no separate VRAM and no extra capacity from a "virtual VRAM". macOS only lets the GPU wire part of it; the cap is `iogpu.wired_limit_mb` (0 = system default, about 75 % on large Macs, e.g. 48 of 64 GiB). It can be raised with `sudo sysctl iogpu.wired_limit_mb=N`; it resets on reboot; Apple does not document it. Older macOS used `debug.iogpu.wired_limit` (bytes). Community advice: leave 8-16 GiB (5/6/8 GiB on 16/24/32 GiB Macs) for macOS; too high causes swapping. Reports exist of apps (LM Studio) still capping lower, so verify in the app's log.
- Speed is bound by memory bandwidth: M4 Pro 273, M4 Max 410/546, M3 Ultra 819 GB/s (Apple's figures). macOS swaps to the SSD automatically (no page file to size), and heavy swapping is very slow.
`x3mem-mac` (read-only) reads `hw.memsize`, `machdep.cpu.brand_string`, `iogpu.wired_limit_mb` and `vm_stat`, then prints the same fit report and top-3 recommendation as the Windows tray, counting the unified pool once, and prints the `sysctl` line it would suggest. It never changes anything. `--limit-mb N` shows what a higher limit would allow.
Honest limits: the logic is unit-tested on Linux, but `x3mem-mac` has NOT been run on a real Mac (no Apple target or Mac here). The default-limit figure and per-chip bandwidths are estimates/published peaks, real throughput is lower.

### `x3mem-mac --apply` (2026-12-28)
`x3mem-mac --apply <MiB|recommended> --confirm` runs `sudo sysctl iogpu.wired_limit_mb=N` so a larger model can be wired for the GPU; `--apply 0 --confirm` restores the default. The value is checked first (at least half of memory, at most total minus the reserve). Without `--confirm` it only prints what it would do. It resets on reboot. This raises the GPU's share of the same memory; it does not add memory, and heavy swapping is still slow. Validation is unit-tested; the sysctl call has not been run on a real Mac.

### All platforms: what virtual memory can do (2026-12-28)
`x3mem-fit` (Linux; read-only) prints the same fit report from /proc/meminfo and nvidia-smi, then the advice for the OS. `x3mem-fit --platform windows|macos|linux|android|ios` prints only the advice. Summary:
- Windows: enlarge the page file (x3mem-tray / x3mem apply). macOS: swap is automatic; raise the GPU share with `x3mem-mac --apply`. Linux: add swap or zram (needs root).
- Android: not user-settable in general (vendor "RAM expansion" on some phones; zram/swap with root only); not supported by x3mem. iPhone/iPad: no swap and no user setting; a bigger limit needs the developer's increased-memory-limit entitlement, so choose a smaller model.
- Enlarging virtual memory lets a bigger model load but the part on disk is slow; it does not add GPU memory. Tested by running `x3mem-fit` on Linux here; Windows/macOS paths are not run on real machines, phones are advice only.

## Which devices can change virtual memory? `x3mem-guide` (2026-12-28)
`x3mem-guide <windows|linux|mac|android|ios|ipad>` prints what is and is not possible. Summary: Windows (page file), Linux (zram/swap) and Mac (GPU wired limit) can be changed with a tool. Android stock has zRAM only; some makers offer it in Settings (Samsung RAM Plus, Xiaomi memory extension), otherwise root; weights compress poorly. iPhone/iPad have no disk swap and no user setting; only a developer-side entitlement raises the per-app limit and its effect varies by model. x3mem cannot change Android/iOS. Nothing here guarantees a larger model will run; speed drops when memory spills to storage.

### All platforms: what can be changed (2026-12-28)
`x3mem-guide` / `x3mem-fit --platform <windows|linux|macos|unix|hpc|android|ios>` explain, per platform, whether the memory a model can use can be enlarged. Windows (page file), Linux (zram/swap, root), macOS (GPU limit via `x3mem-mac --apply`) and other Unix (swapon, root) can; shared supercomputer nodes (ask the scheduler for a bigger node), Android (vendor "RAM expansion" or root only) and iPhone/iPad (no swap; developer entitlement only) cannot be changed by x3mem. A larger virtual memory lets a bigger model load, but the part on disk is slow; it is a possibility, not a guarantee. Only the Linux and Windows-tray tools were run here; nothing was run on a phone, a Mac or a cluster.

### Memory-mapped files (`src/memfiles.rs`, `x3mem-diskbench`) (2026-12-28)
The Rust counterpart of Nim's `std/memfiles` (found by the owner's web search): map a file and use it as a byte slice, so the OS pages it in from the SSD/HDD with no copy into a buffer. `MemFile::open`, `advise(Sequential|Random)`, `prefetch(start, len)` (Unix; no-op on Windows). `x3mem-diskbench FILE` measures buffered read, mmap sequential and mmap random 4 KiB reads.
Honest limits: mmap does not make a disk faster than the disk. It removes copies and lets the OS read ahead; random access to pages that are not cached still waits for the SSD/HDD. The only test run here was a 512 MiB file on a Linux VM, whose numbers (GB/s) are the OS cache, not a disk; it proves the code runs, not how fast your SSD is. Measure on your PC with a file larger than free RAM before using any figure.
Port coverage (2026-12-28): besides read-only `MemFile`, `MemFileMut` ports Nim's read/write open, `newFileSize` (create or truncate), `flush` and `resize`; `lines()` ports `memSlices`/`lines` (splits on `\n`, drops a trailing `\r`); `open_range` ports the offset/size mapping. Not ported: Nim's `mapMem`/`unmapMem` on a raw handle and `memfiles.open` flags beyond these. Tested on Linux only (7 tests).

### memfiles on every OS, and unified memory (2026-12-28)
- Linux, macOS, FreeBSD and other Unix: `MemFile::advise(Sequential|Random)` and `prefetch` use `madvise` (`SEQUENTIAL`/`RANDOM`/`WILLNEED`).
- Windows 8+: `prefetch` uses `PrefetchVirtualMemory` (large concurrent reads; a strong hint the memory manager may ignore or partly honour). Windows has no per-mapping sequential/random hint, so `advise` does nothing there.
- Not available: Android and iOS were not built or run (mmap and `madvise` exist there, but nothing was tested); a phone's per-app memory limit still applies to mapped pages.
- Apple unified memory: CPU and GPU share one pool, so a mapped model file is reachable by the CPU with no copy. Web reports say wrapping an mmap region as a Metal buffer (`newBufferWithBytesNoCopy`, shared mode) makes Metal back every page, so GPU use does not stay demand-paged and wired memory grows by about the mapped size; plan for the model to occupy that much of the GPU limit. This was not tested here.
- Tested: unit tests on Linux only; the Windows target builds. Nothing was run on Windows, macOS, a phone or a cluster.

### Layer streaming for models bigger than memory: `src/spill.rs` (2026-12-28)
A hybrid of the researched designs, re-implemented in Rust (ideas only, no code copied): stream layers from the SSD (ssd-llm), prefetch the next layers while the current one computes, keep chosen layers (e.g. embeddings) pinned, drop least-recently-used layers when a memory budget is exceeded, and map the file with `SEQUENTIAL`/`WILLNEED` hints (llama.cpp style); on Windows prefetch uses `PrefetchVirtualMemory`. `Planner` is pure logic (budget never exceeded, current and next layers never dropped, pinned layers never dropped, wrap-around for the next token); `Streamer` applies it to a `MemFile`. Layer byte ranges come from the model file's own index (e.g. GGUF/safetensors), which this module does not parse yet. Unit-tested on Linux (22 lib tests); no real model or timing was run, so there is no speed claim. Apple GPU caveat as above: a Metal buffer over mapped memory makes every page resident.

## SBM placement and Engram-style tiers (2026-12-28, unmeasured) / SBM配置とEngram式の階層

**日本語**: `src/sbm.rs` に2つ入れた。(1) 東芝の疑似量子コンピューター(シミュレーテッド分岐マシン、Goto 2019/2021の公開アルゴリズム)と同じ考え方を、依存ゼロのRustで独自実装し、容量制限の下でどの層をVRAM/RAMに置くかを決める(`place_layers`)。東芝製品(SQBM+)ではなく、速さの比較はしていない。(2) DeepSeekの Engram(arXiv 2601.07372、トークンIDから決まる辞書引きテーブルはGPUに置かずホストRAMへ逃がしても遅くならない、という理論)に倣い、辞書引き型のテーブルをRAM/ディスクへ、密な層をVRAMへ振り分ける簡易計画(`plan_tiers`)。Engram本体の実装ではない。ユニファイドメモリー(Apple等)ではVRAMとRAMが同じ容量なので、計画の入力に合計を渡す。**未測定**: 速度・精度の数字は無い。「折りたたみ」風の名前の理論は特定できず、Engram・MoE・SBMのどれを指すかユーザー確認待ち。
**English**: `src/sbm.rs` holds two things. (1) An independent dependency-free Rust implementation of simulated bifurcation (the published algorithm behind Toshiba's quantum-inspired machine) that decides which layers sit in VRAM/RAM under a capacity limit (`place_layers`); not Toshiba's SQBM+, no speed comparison made. (2) A simple tier plan (`plan_tiers`) after DeepSeek's Engram (arXiv 2601.07372: index-addressed lookup tables can live in host RAM with little slowdown): lookup tables go to RAM/disk, dense layers to VRAM; not an Engram implementation. On unified memory (Apple etc.) VRAM and RAM are one pool, so pass the total. **Unmeasured**: no speed or quality numbers. The "folding"-like theory name is unidentified (Engram, MoE or SBM?); awaiting the user's confirmation.

## Folding a big model onto few GPUs: fold.rs + modelindex.rs (2026-12-28, unmeasured) / 少ないGPUへの「折りたたみ」

**日本語**: ユーザー提示の「折りたたみ理論」(DeepSeekのMLAでKVキャッシュを潜在ベクトルへ圧縮 + MoEの専門家をGPU/RAMへ振り分け + 低ビット量子化)を、純計算で実装した。`src/fold.rs`: `kv_bytes_standard` / `kv_bytes_mla`(KVキャッシュ容量の比較)、`weight_bytes`(ビット数別の重み容量)、`plan_experts`(よく選ばれる専門家をSBMでVRAMへ、残りをRAM→ディスクへ)、`gpu_hit_share`。`src/modelindex.rs`: safetensors/GGUFのヘッダだけを読み層ごとのバイト範囲を取り、`plan_file`(層・表の置き場所)と`open_streamer`(`spill.rs`へ実範囲を渡す)に繋いだ。合成ファイルでの単体テストのみ通過(実モデル未検証)。速度・精度は未測定。**Macの注意(検索で確認)**: mmapした領域を1つのMetalバッファで包むと、触った量より多く(報告例: 2 GiB触って8〜10 GiB増)wired(固定)メモリが増える。pread で埋めた小さなスロットを包む方式の方が増えが小さい、という報告がある(antirez/ds4 issue #638)。Mac GPU では mmap 全体を包まず、スロット方式にすること。
**English**: The user's "folding" idea (DeepSeek MLA compresses the KV cache into latent vectors + MoE experts split between GPU/RAM + low-bit quantisation) as pure arithmetic. `src/fold.rs`: KV-cache size standard vs MLA, weight bytes by bit width, `plan_experts` (hot experts to VRAM via SBM, the rest to RAM then disk), `gpu_hit_share`. `src/modelindex.rs`: reads only the safetensors/GGUF header, gets real per-layer byte ranges, and feeds `plan_file` and `open_streamer` (real ranges into `spill.rs`). Passes unit tests on synthetic files only (no real model yet); no speed or quality measured. **Mac caution (confirmed by search)**: wrapping one mmap region in a single Metal buffer grew wired memory far beyond what was touched (reported: touching 2 GiB wired +8-10 GiB), while small pread-filled slots stayed small (antirez/ds4 issue #638). On Mac GPUs use slots, not a whole-file wrap.
