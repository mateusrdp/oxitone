# Stem removal on graphics cards

Stem removal has been tested on **one** graphics card, an Nvidia GeForce RTX 3080 Ti with driver 620.70.10 on Debian. The project has no other. This page is for people who do, above all with an AMD or Intel card: what is known, how to make a report, how to read it, and what is left to do.

You do not have to know the code to make a report. It takes a build from source and 5 to 15 minutes of computing.

## What is known, and what is not

| | State |
|---|---|
| RTX 3080 Ti, Vulkan and CUDA | Measured: [performance.md](performance.md) |
| Other Nvidia cards and drivers | Nobody has tried |
| AMD cards | Nobody has tried |
| Intel cards, built in or separate | Nobody has tried |
| Mesa's software driver, lavapipe | The network calculates correctly at windows up to 5 s, far too slowly to use. At 7.8 s it needs a longer buffer than lavapipe allows. It shows that the kernels run under Mesa. It says nothing about the compilers of Mesa's drivers for AMD (RADV) or Intel (ANV), and nothing about speed |

The Vulkan engine contains nothing made for one maker, so it may work on any card with a Vulkan driver. These are assumptions until someone measures (D144):

- **Correctness.** Burn, the library underneath, measures several kernels for each operation and picks the fastest. It never checks their results. On the RTX 3080 Ti two families of kernels were wrong and are left out (D127, D163). Your card may prefer another one that nobody has checked.
- **A wrong engine is refused.** After loading, each engine separates a test signal and is compared with the official program (D138). If it is wrong, its tuning is made anew, at most twice (D165). If that does not help, the app plays the original.
- **Slow passes after a start.** Nvidia's driver compiles running kernels again, which makes some passes slow, once per start. Every card therefore waits for 30 hops before stems are heard (D140). Other cards probably wait for nothing.
- **Speed.** The default hop of 0.5 s allows 350 ms for a pass, and the RTX 3080 Ti takes about 240. A slower card needs a longer hop, which *Calibrate* in the app finds, or a shorter window.
- **A driver that hangs** cannot be ruled out. The self-test does not protect against that, so save your work before the first try.

## Making a report

### 1. Build the tool

You need git, a C compiler, `libclang` and [Rust](https://rustup.rs). The stem removal tool needs nothing else of what the app does.

```sh
# Debian, Ubuntu
sudo apt install git curl build-essential pkg-config libclang-dev
# Fedora
sudo dnf install git curl gcc gcc-c++ make pkgconf-pkg-config clang-devel
# both
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"

git clone https://github.com/mateusrdp/oxitone
cd oxitone
git switch develop
cargo build --release -p oxitone-stems --features vulkan,autotune
```

The build takes 5 to 15 minutes and about 2 GB. Warnings about `burn-cubecl` are normal.

### 2. Download the model

```sh
curl -L -o htdemucs_6s.safetensors https://huggingface.co/adefossez/HTDemucs-6s/resolve/3c5ee475be622df764938de97e4281a7b07ffa58/5c90dfd2.safetensors
echo "d2a1745f0744721f6b8ca5bf469b67c651ea5ed1b52998cab033b2158609d411  htdemucs_6s.safetensors" | sha256sum -c
```

It is 55 MB, from the page of the model's author. Its licence is unclear and probably does not allow commercial use, so do not pass it on. If you have downloaded it in OxiTone, use `--weights ~/.local/share/oxitone/models/htdemucs_6s.safetensors` below instead.

### 3. Choose the card

```sh
target/release/stems-bench cards
```

lists every card with a Vulkan driver, and marks the one that is used: the first separate card, or else a built-in one. If yours is missing, its Vulkan driver is not installed (`mesa-vulkan-drivers` on Debian, Ubuntu and Fedora for AMD and Intel).

To use another one, set `CUBECL_WGPU_DEFAULT_DEVICE` to the name in front of it, for the report and for OxiTone alike:

```sh
export CUBECL_WGPU_DEFAULT_DEVICE='IntegratedGpu(0)'
```

### 4. Run the report

Close programs that use the card, such as games and videos, and leave the computer alone meanwhile.

```sh
target/release/stems-bench report
```

It writes `stems-report.txt` and sends nothing. The file names your card, driver, processor, distribution and kernel version. It leaves out user name, computer name, folders and serial numbers. Read it before you post it all the same.

If it hangs, stop it with Ctrl+C. What it found until then is in the file, and is useful too.

### 5. Send it

Open an issue with the template [Graphics card report](https://github.com/mateusrdp/oxitone/issues/new?template=graphics-card-report.yml) and attach the file. A report of a card that works is as welcome as one of a card that does not.

The app shows a warning for every card that is not in the list `TESTED` in `crates/oxitone-stems/src/cards.rs`. A card is added there, by the PCI numbers in the report, once the report is complete, the self-test passed at every window, and an hour of playing (step 4 below) had no late hop.

## Reading the report

**Cards.** All cards, with the one that was used. `buffers up to` should be at least 221 MiB: with less, the 7.8 s window fails with "out of memory", however much memory the card has.

**Self-test**, for each window twice: once with empty caches, once with filled ones.

- `error` is the largest difference from the official program. Up to 5e-4 is accepted. The RTX 3080 Ti has about 5e-8 on Vulkan. A value between 1e-6 and 5e-4 passes, but is worth a look.
- `start` is the time until the engine is ready. The first one includes tuning and can take minutes.
- `next pass` is the time of one pass. At the 5 s window it should stay below 0.35 s for the default settings.
- After a refusal, the errors of the single stems follow, and the kernels that the tuning chose. For the second and third attempt only those that changed are listed. See step 2 below.

**Stream, 60 s** plays a test signal at the pace of a sound card.

- `late hops` should be 0. A few right after the first start can be the driver compiling (D140).
- `measured delay` has to equal `reported`.
- `slowest of the first 100 passes`: neighbouring numbers that take about twice as long as the median mean that the driver compiled kernels again at that point. The first 30 passes are not heard.
- If a pass is too long for the default hop, the report takes a longer one and says so. If it is too long for any hop, there is no stream.

**Stream with calibration** is the second start. It finds the shortest hop that the card keeps up with, then goes on with it for 15 s.

**End** with `complete` means that nothing was cut off.

## What is left to do

For someone with an AMD or Intel card who wants to go further. The [README of the crate](../crates/oxitone-stems/README.md) explains the other commands of `stems-bench`.

1. **Correctness.** Run the report. If the self-test passes at every window, correctness is settled for this card and driver. Run it with the four-stem model as well: `--model htdemucs --weights …`, with the file named in the crate's README.
2. **If the self-test fails, find the kernel.** The report lists the kernels of each attempt. Attempts that differ in their result, or a list that names a kernel no good card uses, narrow it down. Leave out autotune's strategies one at a time in `crates/oxitone-stems/vendor/burn-cubecl/src/kernel/matmul/tune/base.rs`, build, and repeat `stems-bench self-test` with a new `--cache` folder until it passes. `patches/burn-cubecl-0.20.1-no-double-unit.patch` and `…-no-ordered-double.patch` show how the two known families were left out. Add yours in the same way, with a patch file.
3. **Slow passes after a start.** Look at the slowest passes of both streams, and repeat `stems-bench play` a few times. If they never come in a group, the 30 unheard hops can be limited to Nvidia (`VULKAN_SETTLING` in `src/worker.rs`, D140).
4. **One hour.** Run `stems-bench play --seconds 3600`, with the hop from the calibration if the default is too short (`--hop`). Record hop, delay, late hops and memory (`ps -o rss= -C stems-bench`, at the start and at the end) in `docs/performance.md`.
5. **In the app.** Play music through OxiTone with stem removal on Vulkan: change settings, switch it off and on, and suspend and resume the computer.
6. **Only if Vulkan is wrong or too slow on AMD:** try Burn's `rocm` backend as another engine. It needs AMD's ROCm libraries on the user's computer. Nobody has tried it.

### Mesa without a card

`stems-bench --software self-test` runs the Vulkan engine on the processor, with Mesa's lavapipe (in the same package as the drivers for AMD and Intel). It is useful to check a change to the kernels under a second driver. OxiTone itself refuses that driver, because a pass takes about as long as the music it covers.
