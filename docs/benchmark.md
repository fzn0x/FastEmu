# Benchmark

This page compares FastEmu with MicroEmulator 2.0.4 on one Windows
computer, and FastEmu's Android app with J2ME Loader 1.9.0 on an Android
emulator. It measures how soon a game shows its first frame, how much
memory and processor time a game takes, many games at once, and how fast
each runs game code. It also says plainly where MicroEmulator and J2ME
Loader are faster.

The numbers come from `cargo xtask bench`, a tool in FastEmu's
repository. It runs the same JARs on both emulators the same way, with no
window on the computer and no person at the keyboard. Anyone can run it
again: see [Run it yourself on Windows](#run-it-yourself-on-windows) and
[Run it yourself on Android](#run-it-yourself-on-android).

## Results on Windows

These numbers come from one run of the bench, 4 runs of each
measurement, with no window.

| What | Value |
| --- | --- |
| Date | 2026-11-30, from 11:20 to 13:11 UTC |
| FastEmu | main at commit `0f6f7a7`, the release build, with the sound engine on a silent output. Its compiler is that of issues [#114](https://github.com/fzn0x/FastEmu/issues/114) and [#115](https://github.com/fzn0x/FastEmu/issues/115), now with calls between compiled methods ([#156](https://github.com/fzn0x/FastEmu/pull/156)), inlining of small methods ([#158](https://github.com/fzn0x/FastEmu/pull/158)), allocation in compiled code ([#150](https://github.com/fzn0x/FastEmu/pull/150)), faster library methods ([#151](https://github.com/fzn0x/FastEmu/pull/151) and [#159](https://github.com/fzn0x/FastEmu/pull/159)), methods of up to 2000 instructions ([#154](https://github.com/fzn0x/FastEmu/pull/154)) and a compile thread ([#161](https://github.com/fzn0x/FastEmu/pull/161)) |
| MicroEmulator | 2.0.4, headless through MeBench, relaxed class loading, the JVM's default options |
| Java | Java SE 21.0.2, HotSpot 64-Bit Server VM |
| Processor | Intel Core i7-12700F, 12 cores, 20 logical processors |
| Memory | 31.8 GB |
| Windows | Windows 11 Pro, build 22621, the Balanced power plan |
| Load | idle baseline 1015 ms a second; other load during the measurements 292 (232 to 625) |

Each number is the median of the 4 runs, with the smallest and the
largest in brackets. Times are in milliseconds and memory in MiB.

The idle baseline was 1015 ms a second, over the 1000 at which the bench
flags a computer that was busy before it began, and higher than the 653
of the run that this page showed before. See
[What the bench flagged](#what-the-bench-flagged).

### In short

- **Start.** FastEmu showed a game's first frame 3.9 to 7.4 times
  sooner: 28 to 53 ms against 198 to 232 ms in the six games compared.
- **Memory.** In the six games compared, one game took 53 to 70 MiB of
  RAM in FastEmu and 67 to 182 MiB in MicroEmulator, 1.1 to 3.3 times
  more. All eight games at once took 106 MiB in FastEmu and 814 MiB in
  MicroEmulator's eight processes, or 670 MiB with the small heap. The
  peaks are above the page for 0.2.0, but a run of both versions the
  same day shows that is the day, not the build: see
  [Memory against 0.2.0](#memory-against-020).
- **Processor time in real games.** At the same frame rate, FastEmu used
  less processor time in all five games compared, 1.2 to 6.0 times
  less. Stick Fight comes closest: 24.6 ms a second against 30.1, and
  MicroEmulator's runs of it spread from 26.0 to 34.4. All eight at once
  used 52.4 ms a second in FastEmu and 173.6 in MicroEmulator.
- **Compiled against interpreted, in games.** Every game also ran with
  compiling off. A frame took compiled game code no less processor time
  than interpreted code: 1.1 to 1.2 times more in Star Defender, Tower Guard
  and Traffic Dash, and about the same in the other games that draw
  frames. Peak memory was 0 to 8 MiB more with compiling on. Compiling
  pays in the kernels below, not yet in these games.
- **Game code.** Compiled, the CPU kernels ran 1.1 to 21.9 times faster
  than in FastEmu's interpreter, and FastEmu ran floating point 2.5
  times faster than MicroEmulator. MicroEmulator was still faster in the
  other eight: 1.1 times in integer arithmetic, 1.6 to 2.0 times in
  collections, sorting, `long` arithmetic and the sieve, and 5.7 to 11.8
  times in method calls, objects and strings. Since 0.2.0
  the call kernel went from 60.5 to 18.1 ms and the actors kernel from
  64.6 to 15.4. See
  [Where MicroEmulator is faster](#where-microemulator-is-faster).
- **Drawing.** FastEmu was faster in six of the eight drawing kernels,
  1.3 to 6.7 times, and MicroEmulator at text, 1.7 times, and at lines,
  1.1 times.

### Headline

| Measure | FastEmu | MicroEmulator | Ratio |
| --- | --- | --- | --- |
| Start to first frame, scene, ms | 31 (27 to 36) | 204 (196 to 213) | FastEmu 6.6x faster |
| Real games, start to first frame | see below | see below | FastEmu 3.9x to 7.4x faster in 6 |
| Real games, CPU at the same frame rate | see below | see below | FastEmu 1.2x to 6.0x less in 5 |
| Real games, peak working set | see below | see below | FastEmu 1.1x to 3.3x less in 6 |
| Scene at 30 fps, CPU ms a second | 6.2 (6.1 to 6.4) | 11.4 (11.2 to 12.2) | FastEmu 1.8x less |
| Scene, peak working set, MiB | 37.0 (37.0 to 37.4) | 76.7 (76.6 to 76.8) | FastEmu 2.1x less |
| Scene, private bytes, MiB | 19.0 (18.3 to 19.2) | 626.4 (626.4 to 626.5) | FastEmu 33.0x less |
| Scene, peak working set, MiB, MicroEmulator small heap | 37.0 (37.0 to 37.4) | 72.2 (72.1 to 72.6) | FastEmu 1.9x less |
| Eight at once, peak working set, MiB (MicroEmulator: sum of 8 processes) | 106.2 (105.2 to 106.9) | 814.1 (790.2 to 819.1) | FastEmu 7.7x less |
| Eight at once, private bytes, MiB (MicroEmulator: sum) | 88.4 (87.7 to 88.7) | 5055.6 (5050.0 to 5070.3) | FastEmu 57.2x less |
| Eight at once, CPU ms a second | 52.4 (49.9 to 53.7) | 173.6 (169.2 to 187.7) | FastEmu 3.3x less |
| CPU kernels, warm | see below | see below | MicroEmulator 1.1x to 11.8x faster in 8; FastEmu 2.5x faster in 1 |
| CPU kernels, cold | see below | see below | MicroEmulator 1.2x to 6.3x faster in 7; FastEmu 1.1x to 2.1x faster in 2 |
| Memory kernels, warm | see below | see below | MicroEmulator 3.8x to 35.0x faster in 2; FastEmu 4.1x faster in 1 |
| Drawing kernels, warm | see below | see below | MicroEmulator 1.1x to 1.7x faster in 2; FastEmu 1.3x to 6.7x faster in 6 |
| Drawing kernels, cold | see below | see below | MicroEmulator 1.2x to 1.4x faster in 2; FastEmu 1.4x to 6.4x faster in 5 |
| Unpaced frame loop, frames a second | 18589.3 (17701.7 to 18756.7) | 7806.3 (7733.3 to 7949.3) | FastEmu 2.4x more frames |
| Kernel run, cores in use (CPU time over wall time) | 1.00 (0.98 to 1.00) | 1.03 (1.03 to 1.03) | about the same |

### The real games

CPU is processor time. Peak WS is the most RAM the process held;
private is what it reserved for itself. For all at once, the first
frame is when the last game showed its first, and MicroEmulator's
numbers are the sums of its processes. To keep the table narrow, only
the first frame and CPU a second show their ranges; `bench.md` has the
rest.

| Game | Emulator | First frame, ms | fps | CPU ms/s | CPU ms/frame | Peak WS, MiB | Private, MiB | Screen |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Scene, 30 fps | FastEmu | 31 (27 to 36) | 30.0 | 6.2 (6.1 to 6.4) | 0.21 | 37.0 | 19.0 | 240x320 |
| Scene, 30 fps | MicroEmulator | 204 (196 to 213) | 30.0 | 11.4 (11.2 to 12.2) | 0.38 | 76.7 | 626.4 | 240x320 |
| Scene, 30 fps | MicroEmulator, small heap | 198 (191 to 205) | 30.0 | 10.7 (10.7 to 11.3) | 0.36 | 72.2 | 54.6 | 240x320 |
| Block Fall | FastEmu | 50 (46 to 91) | 19.9 | 5.2 (5.2 to 5.4) | 0.26 | 53.1 | 34.3 | 240x320 |
| Block Fall | MicroEmulator | 198 (193 to 216) | 19.1 | 23.9 (22.4 to 24.2) | 1.24 | 90.9 | 634.6 | 240x320 |
| BombMan | FastEmu | 28 (27 to 29) | 29.7 | 15.7 (15.7 to 15.8) | 0.53 | 55.4 | 36.0 | 240x320 |
| BombMan | MicroEmulator | 203 (197 to 215) | 39.6 | 60.7 (56.1 to 62.1) | 1.53 | 181.8 | 637.3 | 240x320 |
| Shooter | FastEmu | 32 (27 to 35) | 0.0 | 1.5 (1.5 to 1.5) | n/a | 50.2 | 31.9 | 240x320 |
| Shooter | MicroEmulator | 199 (192 to 205) | 0.0 | 0.9 (0.9 to 1.0) | n/a | 57.5 | 625.0 | 176x176 |
| Skocko | FastEmu | 31 (30 to 32) | 1.0 | 1.7 (1.6 to 1.7) | 1.66 | 36.7 | 18.4 | 240x320 |
| Skocko | MicroEmulator | 206 (197 to 213) | 1.0 | 4.1 (1.4 to 4.1) | 4.08 | 69.6 | 634.8 | 176x176 |
| Star Defender | FastEmu | 52 (48 to 102) | 19.9 | 5.9 (5.3 to 6.4) | 0.29 | 58.7 | 35.0 | 240x320 |
| Star Defender | MicroEmulator | 202 (199 to 302) | 19.7 | 19.9 (19.3 to 20.7) | 1.01 | 89.7 | 631.2 | 240x320 |
| Stick Fight | FastEmu | 53 (52 to 70) | 30.0 | 24.6 (23.1 to 25.4) | 0.82 | 69.6 | 49.6 | 240x320 |
| Stick Fight | MicroEmulator | 232 (218 to 242) | 29.3 | 30.1 (26.0 to 34.4) | 1.03 | 108.0 | 636.4 | 240x320 |
| Tower Guard | FastEmu | 49 (45 to 102) | 19.9 | 6.3 (6.2 to 6.3) | 0.32 | 56.4 | 35.6 | 240x320 |
| Tower Guard | MicroEmulator | 207 (201 to 214) | 19.1 | 37.5 (37.2 to 38.0) | 1.96 | 89.3 | 629.3 | 240x320 |
| Traffic Dash | FastEmu | 47 (47 to 48) | 19.9 | 6.8 (5.6 to 7.2) | 0.34 | 58.6 | 36.0 | 240x320 |
| Traffic Dash | MicroEmulator | 204 (199 to 242) | 19.3 | 10.6 (10.1 to 11.7) | 0.55 | 66.5 | 628.5 | 240x320 |
| All at once | FastEmu | 72 (70 to 104) | 140.2 | 52.4 (49.9 to 53.7) | 0.37 | 106.2 | 88.4 | 240x320 |
| All at once | MicroEmulator | 387 (371 to 397) | 147.3 | 173.6 (169.2 to 187.7) | 1.18 | 814.1 | 5055.6 | 176x176, 240x320 |
| All at once | MicroEmulator, small heap | 387 (374 to 401) | 147.3 | 156.6 (153.8 to 176.4) | 1.06 | 669.5 | 515.0 | 176x176, 240x320 |

Three games are left out of some ratios:

- **Shooter and Skocko** draw on a screen that is not full screen. On
  MicroEmulator that screen is 176x176, so the two emulators drew
  different pictures, and these games are left out of every ratio.
  Shooter's title screen drew no new frame while it was measured, on
  either emulator.
- **BombMan** ran at 29.7 frames a second on FastEmu and 39.6 on
  MicroEmulator, so its processor times are not compared. Its loop waits
  50 ms less the whole time of the frame before, waits included. So it
  takes turns between a short frame and a long one. Under FastEmu's
  frame cap, the short frame lasts one 60 Hz slot, 16.7 ms, and a pair
  takes 66.7 ms: 30 frames a second. MicroEmulator has no cap, so the
  short frame takes almost no time, and a pair takes 50 ms: 40 frames a
  second.

Block Fall, Star Defender, Tower Guard and Traffic Dash ran at 19.9
frames a second on FastEmu and at 19.1 to 19.7 on MicroEmulator. Stick
Fight ran at 30.0 and 29.3.

### Real games, compiled and interpreted

Each game ran on FastEmu with compiling on, the default, and with
`FASTEMU_JIT=0`, from the same two samples. Processor time is compared a
frame, so a side that draws fewer frames does not look cheaper for it.
Only medians are shown; `bench.md` has the ranges.

| Game | fps | Compiled CPU ms/frame | Interpreted CPU ms/frame | CPU a frame | Compiled peak WS, MiB | Interpreted peak WS, MiB | Peak WS |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Block Fall | 19.9 | 0.26 | 0.26 | about the same | 53.1 | 50.5 | interpreted 1.1x less |
| BombMan | 29.7 | 0.53 | 0.52 | about the same | 55.4 | 52.9 | about the same |
| Shooter | 0.0 | n/a | n/a | n/a | 50.2 | 50.2 | about the same |
| Skocko | 1.0 | 1.66 | 1.67 | about the same | 36.7 | 36.7 | about the same |
| Star Defender | 19.9 | 0.29 | 0.25 | interpreted 1.2x less | 58.7 | 50.5 | interpreted 1.2x less |
| Stick Fight | 30.0 | 0.82 | 0.81 | about the same | 69.6 | 62.0 | interpreted 1.1x less |
| Tower Guard | 19.9 | 0.32 | 0.29 | interpreted 1.1x less | 56.4 | 51.0 | interpreted 1.1x less |
| Traffic Dash | 19.9 | 0.34 | 0.30 | interpreted 1.1x less | 58.6 | 50.9 | interpreted 1.2x less |

Interpreted took 1.1 to 1.2 times less processor time a frame in Star
Defender, Tower Guard and Traffic Dash, and the same in Block Fall,
BombMan, Skocko and Stick Fight. Interpreted held 0 to 8 MiB less at its
peak: Star Defender 8.2, Stick Fight 7.6, Traffic Dash 7.7, Tower Guard
5.4, Block Fall 2.6, BombMan 2.5, and the same in Shooter and Skocko.
Shooter and Skocko draw few or no frames and barely compile anything, so
they have no frame to gain or lose.

A game that draws a few sprites a frame, as these do, spends little
time in the loops the compiler speeds up, and what compiling costs is
spent on the compile thread and in the memory of the machine code. The
compiler still pays where a game runs a tight loop for long, as the
kernels show.

Compiling costs a game processor time while it compiles. A first build
of the compiler compiled every method after 1000 calls, at any length.
In this bench Stick Fight then took 32.1 ms a second and 96 MiB at its
peak, more than it took interpreted. Its main loop alone, 3278
instructions, took 145 ms to compile. Since then FastEmu compiles a
method only after 10000 calls, as HotSpot's server compiler counts
them, so a method that runs once a frame waits minutes. It compiles
methods of up to 2000 instructions, those over 500 with Cranelift's
single-pass register allocator, which compiles them about twice as
fast. And Cranelift's part of every compile runs on a compile thread of
its own, so the game's thread waits only for FastEmu's part: in
[#161](https://github.com/fzn0x/FastEmu/pull/161)'s measure of Stick
Fight's first 45 seconds, the game's thread waited 28 ms in all for its
compiles instead of 361. Stick Fight's main loop, over 3000
instructions, still stays interpreted. In this run Stick Fight took
24.6 ms a second and 69.6 MiB at its peak, and 24.4 and 62.0
interpreted.

### Memory against 0.2.0

Every game's peak working set in this run is above the one on this page
for 0.2.0: Block Fall 47.1 then and 53.1 now, BombMan 49.0 and 55.4,
Shooter 44.9 and 50.2, Skocko 31.1 and 36.7, Star Defender 50.8 and
58.7, Stick Fight 60.5 and 69.6, Tower Guard 48.2 and 56.4, Traffic Dash
51.1 and 58.6, the scene 31.6 and 37.0, and all eight at once 98.5 and
106.2. That is 5 to 9 MiB, or 12 to 18 percent, in the games and the
scene, and 8 percent in all eight. The runs with compiling off, which
this run has for the first time, are above those numbers too, and so are
Shooter and Skocko, which barely compile.

To see how much of that is the build, FastEmu 0.2.0 (commit `4f8e623`)
and this build (`0f6f7a7`) ran one after the other on the same day, on
the same computer, FastEmu only, 3 runs each, with the scene, Skocko,
Star Defender, Stick Fight and all the games at once. The 0.2.0 run
began at 14:34 UTC and the 0.3.0 run at 14:50, each with the bench of
its own version. Medians, MiB:

| Work | Peak WS, 0.2.0 | Peak WS, 0.3.0 | Private, 0.2.0 | Private, 0.3.0 | Private, 0.3.0 interpreted |
| --- | --- | --- | --- | --- | --- |
| Scene | 37.0 | 27.0 | 18.8 | 19.1 | n/a |
| Skocko | 36.7 | 25.4 | 18.5 | 18.4 | 18.5 |
| Star Defender | 55.5 | 49.1 | 33.8 | 35.4 | 32.1 |
| Stick Fight | 64.0 | 59.1 | 46.7 | 50.6 | 44.4 |
| All at once | 86.4 | 80.9 | 67.1 | 68.6 | n/a |

- **Peak working set was lower in 0.3.0 in every row**, by 5 to 11 MiB,
  and 0.2.0 here peaked as high as this page's 0.3.0 run: the scene
  37.0 and Skocko 36.7 are the same numbers. So the rise from page to
  page is not the build. The peak working set moves with the computer's
  memory state and with the order of the runs, by up to about 10 MiB
  here, and it is not a steady measure of a build. This page does not
  name what moved it.
- **Private bytes moved far less, and they show the build.** In the
  scene and Skocko, where little compiles, they are the same: 18.8 and
  19.1, 18.5 and 18.4. In Star Defender they are 1.6 MiB higher in 0.3.0
  and in Stick Fight 3.9 MiB, 8 percent, where longer methods compile
  and inline. The A/B does not split that into code and tables. With
  compiling off, 0.3.0's private bytes are below 0.2.0's compiled ones in
  both games.
- **Processor time** in the same A/B, compiled and interpreted in 0.3.0:
  Star Defender 5.5 against 5.0 ms a second, Stick Fight 24.5 against
  23.9. The load was lighter than in the page's run: idle baselines of
  281 and 306 ms a second.

Compare peak working sets only within one run. Across pages, private
bytes are the better number.

### CPU kernels

Time of one repetition, ms. Warm is the median of rounds 2 to 5; cold is
the first repetition. `+/-S` marks a time under 20 steps of the clock:
it is within S ms of the true time.

| Kernel | FastEmu warm | FastEmu cold | MicroEmulator warm | MicroEmulator cold | Warm ratio |
| --- | --- | --- | --- | --- | --- |
| cpu.int | 14.53 (14.33 to 14.64) | 16 (+/-1) | 13.49 (13.47 to 13.53) | 17 (+/-2) | MicroEmulator 1.1x faster |
| cpu.call | 18.07 (17.89 to 18.27) | 19 (+/-1) | 2.27 (2.25 to 2.31) | 3 (+/-2) | MicroEmulator 8.0x faster |
| cpu.sieve | 11.83 (11.78 to 12.00) | 14 (+/-1) | 6.00 (5.96 to 6.29) | 12 (+/-2) | MicroEmulator 2.0x faster |
| cpu.sort | 13.72 (13.49 to 13.90) | 18 (+/-1) | 8.23 (8.20 to 8.25) | 10 (+/-2) | MicroEmulator 1.7x faster |
| cpu.actors | 15.38 (15.20 to 16.42) | 22 | 1.31 (1.26 to 1.36) | 4 (+/-2) | MicroEmulator 11.8x faster |
| cpu.long | 6.89 (6.78 to 7.91) | 8 (+/-1) | 3.84 (3.82 to 3.88) | 5 (+/-2) | MicroEmulator 1.8x faster |
| cpu.float | 9.22 (9.05 to 9.36) | 10 (+/-1) | 22.59 (22.54 to 22.74) | 22 (+/-2) | FastEmu 2.5x faster |
| cpu.string | 61.57 (60.28 to 62.90) | 76 | 10.74 (10.73 to 10.74) | 18 (+/-2) | MicroEmulator 5.7x faster |
| cpu.collections | 47.75 (47.55 to 48.14) | 48 | 29.07 (28.97 to 29.11) | 40 | MicroEmulator 1.6x faster |

### Memory kernels

Time of one repetition, ms; `mem.gc` is one full collection.

| Kernel | FastEmu warm | FastEmu cold | MicroEmulator warm | MicroEmulator cold | Warm ratio |
| --- | --- | --- | --- | --- | --- |
| mem.small | 85.46 (82.63 to 88.83) | 90 | 2.44 (2.42 to 2.49) | 6 (+/-2) | MicroEmulator 35.0x faster |
| mem.arrays | 50.63 (44.21 to 63.25) | 67 | 13.37 (13.00 to 13.91) | 16 (+/-2) | MicroEmulator 3.8x faster |
| mem.gc | 2.62 (2.28 to 3.03) | 3 (+/-1) | 10.70 (10.62 to 11.01) | 13 (+/-2) | FastEmu 4.1x faster |

Every CPU and memory kernel printed the same check value on both
emulators, compiled and interpreted.

### Compiled and interpreted

The same kernels on FastEmu with compiling on, the default, and with
`FASTEMU_JIT=0`, which leaves everything to the interpreter. Compiled
code was 1.1 to 21.9 times faster in ten of the twelve. In `mem.arrays`
and `mem.gc` the interpreter was 1.3 and 1.1 times faster by the
medians, and the runs of the two overlap.

| Kernel | Compiled warm | Compiled cold | Interpreted warm | Interpreted cold | Warm ratio |
| --- | --- | --- | --- | --- | --- |
| cpu.int | 14.53 (14.33 to 14.64) | 16 (+/-1) | 242.50 (241.17 to 252.33) | 246 | compiled 16.7x faster |
| cpu.call | 18.07 (17.89 to 18.27) | 19 (+/-1) | 89.88 (89.08 to 90.25) | 92 | compiled 5.0x faster |
| cpu.sieve | 11.83 (11.78 to 12.00) | 14 (+/-1) | 109.00 (108.50 to 112.50) | 109 | compiled 9.2x faster |
| cpu.sort | 13.72 (13.49 to 13.90) | 18 (+/-1) | 119.45 (118.00 to 122.90) | 118 | compiled 8.7x faster |
| cpu.actors | 15.38 (15.20 to 16.42) | 22 | 142.81 (141.62 to 145.38) | 142 | compiled 9.3x faster |
| cpu.long | 6.89 (6.78 to 7.91) | 8 (+/-1) | 151.25 (150.88 to 152.62) | 156 | compiled 21.9x faster |
| cpu.float | 9.22 (9.05 to 9.36) | 10 (+/-1) | 170.50 (170.00 to 171.17) | 172 | compiled 18.5x faster |
| cpu.string | 61.57 (60.28 to 62.90) | 76 | 70.47 (69.69 to 70.87) | 69 | compiled 1.1x faster |
| cpu.collections | 47.75 (47.55 to 48.14) | 48 | 58.11 (57.39 to 58.39) | 57 | compiled 1.2x faster |
| mem.small | 85.46 (82.63 to 88.83) | 90 | 159.44 (159.12 to 163.50) | 156 | compiled 1.9x faster |
| mem.arrays | 50.63 (44.21 to 63.25) | 67 | 38.29 (35.32 to 60.74) | 66 | interpreted 1.3x faster |
| mem.gc | 2.62 (2.28 to 3.03) | 3 (+/-1) | 2.34 (2.21 to 2.82) | 3 (+/-1) | interpreted 1.1x faster |

The kernels that gain least spend their time outside the game's own
code: strings and collections in the library's native code, small
objects and arrays in the heap's allocation, and a collection in the
collector. Since 0.2.0, compiled code calls the methods it compiled
directly, makes objects and arrays itself, and runs the library's
shortest methods without a frame, and the call kernel went from 1.5
times faster than interpreted to 5.0, and the actors kernel from 2.2 to
9.3.

### Drawing kernels

Time of one repetition, ms, into a 240x320 image.

| Kernel | FastEmu warm | FastEmu cold | MicroEmulator warm | MicroEmulator cold | Warm ratio |
| --- | --- | --- | --- | --- | --- |
| draw.fillrect | 93.12 (92.75 to 93.83) | 94 | 221.67 (221.33 to 222.33) | 225 | FastEmu 2.4x faster |
| draw.line | 179.67 (178.33 to 181.67) | 177 | 160.92 (155.71 to 162.42) | 142 | MicroEmulator 1.1x faster |
| draw.image | 88.25 (87.75 to 89.17) | 88 | 111.75 (111.20 to 112.70) | 121 | FastEmu 1.3x faster |
| draw.alpha | 171.25 (169.83 to 177.33) | 176 | 283.12 (280.25 to 286.75) | 286 | FastEmu 1.7x faster |
| draw.region | 223.25 (221.33 to 230.00) | 234 | 646.25 (644.50 to 651.50) | 664 | FastEmu 2.9x faster |
| draw.text | 176.58 (174.67 to 178.83) | 176 | 106.85 (100.60 to 113.60) | 130 | MicroEmulator 1.7x faster |
| draw.rgb | 142.69 (138.50 to 143.38) | 143 | 956.25 (952.50 to 962.00) | 921 | FastEmu 6.7x faster |
| draw.scene | 0.04 (0.04 to 0.04) | 0 (+/-1) | 0.10 (0.10 to 0.10) | 0 (+/-2) | FastEmu 2.3x faster |

### The kernel run

| Emulator | Screen | Clock step, ms | CPU time, ms | Wall time, ms | Cores in use | Unpaced frames a second |
| --- | --- | --- | --- | --- | --- | --- |
| FastEmu | 240x320 | 1 | 55906 (55881 to 56107) | 55990 (55986 to 56857) | 1.00 (0.98 to 1.00) | 18589.3 (17701.7 to 18756.7) |
| FastEmu, interpreted | 240x320 | 1 | 60101 (59905 to 60215) | 60992 (59992 to 60996) | 0.99 (0.98 to 1.00) | 17503.0 (17479.3 to 17538.0) |
| MicroEmulator | 240x320 | 2 | 60131 (60079 to 60424) | 58362 (58273 to 58586) | 1.03 (1.03 to 1.03) | 7806.3 (7733.3 to 7949.3) |

### What the bench flagged

- The computer was busy before the bench began: its idle baseline was
  1015 ms a second, over 1000, so the noise flag cannot see load on top
  of it. The run of 0.2.0 had 653. The other load, as the bench counts
  it, was 292 (232 to 625) ms a second during the measurements and 238
  (23 to 828) just before them. The bench's list of problems names no
  measurement run under noise above its threshold.
- Processor time spread more than 15 percent in five rows: Skocko and
  Stick Fight on MicroEmulator, 66 and 28 percent, and Star Defender,
  Traffic Dash and Traffic Dash interpreted on FastEmu, 18, 23 and 16
  percent. Skocko's MicroEmulator row, 4.1 ms a second, is from 1.4 to
  4.1, and Skocko is out of the ratios.

The run was on the Balanced power plan, with other programs open, not
in the best performance mode that
[Runs and a quiet machine](#runs-and-a-quiet-machine) suggests. The load
numbers above say how quiet the computer was.

## Where MicroEmulator is faster

MicroEmulator is a Java program. It runs a game's code on the Java
virtual machine you installed, whose compilers turn the busy code into
machine code with inlining, allocation in the compiled code and years
of tuning. FastEmu has a virtual machine of its own: it interprets a
method first, and compiles it with Cranelift once it is hot, a method at
a time.

Since 0.2.0, compiled code calls the methods it compiled directly,
inlines the smallest, makes objects and arrays itself, does `Math.max`,
`Math.min` and `Math.abs` itself, and lets the library's other short
calls skip the frame they were given. So FastEmu runs arithmetic
about as fast as MicroEmulator, and floating point 2.5 times faster:
9.22 ms against 22.59 a repetition. In integer arithmetic MicroEmulator
was 1.1 times faster, in the sieve, sorting, `long` arithmetic and
collections 1.6 to 2.0 times. Where code calls methods and makes
objects, it was still faster: 8.0 times in calls, 11.8 times in the
actors kernel, 5.7 times in strings, and 35.0 and 3.8 times in making
small objects and arrays. FastEmu was faster at a full collection: 2.62
ms against 10.70.

Against the page for 0.2.0, the gap closed most where the work is calls
and small objects:

| Kernel | MicroEmulator faster, 0.2.0 | MicroEmulator faster, 0.3.0 | FastEmu warm, 0.2.0 to 0.3.0, ms |
| --- | --- | --- | --- |
| cpu.call | 26.7x | 8.0x | 60.47 to 18.07 |
| cpu.actors | 48.4x | 11.8x | 64.56 to 15.38 |
| cpu.string | 9.4x | 5.7x | 101.90 to 61.57 |
| cpu.collections | 4.1x | 1.6x | 119.65 to 47.75 |
| cpu.sort | 2.4x | 1.7x | 19.95 to 13.72 |
| mem.small | 56.2x | 35.0x | 147.81 to 85.46 |
| mem.arrays | 4.5x | 3.8x | 62.30 to 50.63 |

The integer, sieve, `long` and float kernels, which were compiled
already, ran as before.

What is left to gain, as far as the code says:

- **Inlining stops at 35 bytes.** A method of more than 35 bytes of
  bytecode is called, not copied into its caller, and so is one with a
  loop, an exception handler or a lock, and one that calls itself. A
  game's own methods, past a getter, a setter or a constructor, still
  pay for the call. That is the likely cost left in the call and actors
  kernels, 18.07 and 15.38 ms; the bench does not split it out.
- **The library's methods that are not the shortest** still go through
  the virtual machine's Rust code, with a helper around each call. That
  is the likely cost in strings, 61.57 ms against 10.74, and in
  collections; the bench does not split it out either.
- **Allocation goes through Rust's allocator.** Compiled code makes the
  object itself and no longer hands it to the interpreter, but each one
  is a call into the heap, where a Java virtual machine usually moves a
  pointer. Small objects took 85.46 ms against 2.44.

In drawing, MicroEmulator was faster at text, 1.7 times, and at lines,
1.1 times.

A game that draws a few sprites a frame and then sleeps until the next
one spends little time in such loops. For it, the costs that show are
starting up, memory, and the processor time a frame takes, and there
FastEmu used less in all five games compared. Stick Fight comes
closest: 24.6 ms a second against 30.1. A game that makes many objects
or calls many methods of its own each frame can still cost more on
FastEmu. And compiling does not yet make the games here cheaper a
frame than interpreting them, as
[Real games, compiled and interpreted](#real-games-compiled-and-interpreted)
shows.

The Java virtual machine's compiler and garbage collector run on other
cores beside the game, and the bench counts the processor time of every
thread. In the kernel run, that came to 1.03 cores in use against
FastEmu's 1.00. FastEmu's own compile thread counts too.

## Results on Android

FastEmu's Android app and J2ME Loader ran the same JARs on one Android
emulator, 4 runs of each measurement, with no window on the computer and
no tap.

| What | Value |
| --- | --- |
| Date | 2026-11-30, from 13:11 to 14:31 UTC |
| FastEmu | main at commit `0f6f7a7`, the release build for x86_64, with the compiler as in [Results on Windows](#results-on-windows) and the Android changes of [#143](https://github.com/fzn0x/FastEmu/pull/143) (sleeping threads wake only when they must), [#152](https://github.com/fzn0x/FastEmu/pull/152) (a timed wait reads the clock once) and [#144](https://github.com/fzn0x/FastEmu/pull/144) (the window reuses the memory it sends frames through). The app reports its version as 0.2.0, since main has not been released; APK SHA-256 `4d362b6d14bb913f39c8460fd82c492b81672b7ddf32dfbe002113e36329627d` |
| J2ME Loader | 1.9.0, the open release, with the settings it gives a new game: 240x320, GLES drawing, no frame limit, keypad shown |
| Both apps | installed fresh with `adb install -g`, then compiled with `cmd package compile -m speed -f` |
| Emulator | Android emulator 34.2.16, a Pixel 8 with Android 15, API 35, x86_64, the Google Play system image |
| Emulator settings | 4 processors, 4 GB, no window, drawing on the computer's graphics card (`-gpu host`) |
| Computer | the one above: Intel Core i7-12700F, NVIDIA GeForce RTX 3060, Windows 11 Pro |

Each number is the median of the 4 runs, with the smallest and the
largest in brackets. Times are in milliseconds and memory in MiB. The
emulator runs x86_64 Android on the computer's own processor, so these
are not a phone's numbers. Both apps ran on the same emulator the same
way, so the comparison holds.

### Android in short

- **Processor time.** In the six moving games both ran, FastEmu's app
  took 98 to 182 ms of processor time a second, and J2ME Loader 36 to
  74: 2.2 to 2.7 times less. On Skocko's still screen FastEmu took 5.5,
  and J2ME Loader 2.2. On the page for 0.2.0 the games took 2.3 to 2.9
  times less.
- **Across runs.** The emulator itself is not the same from one run to
  the next, and this run did not measure FastEmu's changes side by side
  with the code before them. Both apps took less processor time here
  than on the page for 0.2.0: FastEmu 9 to 19 percent less in the six
  games and J2ME Loader 8 to 16 percent less. So most of the fall is the
  emulator's, and the ratio between the apps, 2.2 to 2.7 against 2.3 to
  2.9, moved by little. This run cannot say how much of that is
  [#143](https://github.com/fzn0x/FastEmu/pull/143),
  [#144](https://github.com/fzn0x/FastEmu/pull/144) and
  [#152](https://github.com/fzn0x/FastEmu/pull/152): in their own
  measures, the first took Stick Fight's game thread from one or two
  wakes a second to none, the second took 10 graphics calls out of each
  frame, and the third saved processor time within the noise of a run.
- **Frames shown.** FastEmu shows nearly every frame a game draws: 29.3
  of Stick Fight's 29.4 a second, and 29.1 of BombMan's 29.2. In the
  games that draw 20 frames a second, both apps showed 19.5.
- **Start.** The first frame came about as soon in both apps, 707 to 885
  ms after the start in FastEmu and 728 to 804 in J2ME Loader: J2ME
  Loader 1.1 to 1.2 times sooner in Star Defender and Stick Fight,
  FastEmu 1.1 times sooner in Block Fall and BombMan, and the same in the
  other three. The scene's first paint came 1.4 times sooner in J2ME
  Loader: 558 ms against 784. Both are sooner than on the page for 0.2.0,
  by about a quarter, in the same way: the emulator's own speed that day.
- **Memory.** J2ME Loader's game process took 2.2 to 2.6 times less: 37
  to 43 MiB against 94 to 110. It keeps its list of games in a second
  process of 17.5 MiB, measured in the scene, and with that added to each
  game it took 1.7 to 1.8 times less. Every game at once took 152 MiB in
  FastEmu; J2ME Loader runs one game at a time.
- **Game code.** FastEmu ran floating point 1.6 times faster than J2ME
  Loader, integer arithmetic about as fast, and the sieve, `long`
  arithmetic and arrays 1.2 to 1.5 times slower. Where code calls methods
  and makes objects, J2ME Loader was still 1.7 to 14.7 times faster: 14.7
  times in calls, 9.8 in small objects, 6.3 in the actors kernel, 3.3 in
  sorting. On the
  very first repetition FastEmu was 6.7 times faster at integer
  arithmetic, before Android's own compiler had warmed up. On the page
  for 0.2.0, J2ME Loader was 3.4 to 51.4 times faster in those
  kernels. See [Where J2ME Loader is faster](#where-j2me-loader-is-faster).
- **Drawing.** FastEmu was faster in six of the seven drawing kernels
  compared, 1.4 to 7.9 times. J2ME Loader drew alpha images 1.7 times
  faster.

### The scene on Android

The scene draws 30 frames a second, and FastEmu's window showed them
all.

| Measure | FastEmu | J2ME Loader | Ratio |
| --- | --- | --- | --- |
| Start to first paint, ms | 784 (670 to 851) | 558 (479 to 628) | J2ME Loader 1.4x sooner |
| Frames shown a second | 30.1 (30.0 to 30.2) | 30.0 (29.9 to 30.0) | about the same |
| CPU ms a second | 148.4 (147.1 to 148.7) | 53.0 (50.7 to 55.0) | J2ME Loader 2.8x less |
| PSS of the game's process, MiB | 75.2 (73.6 to 75.5) | 36.3 (34.6 to 36.7) | J2ME Loader 2.1x less |
| Peak resident, MiB | 179.0 (179.0 to 179.1) | 149.0 (148.7 to 149.0) | J2ME Loader 1.2x less |
| PSS with J2ME Loader's main process, MiB | 75.2 | 53.8 | J2ME Loader 1.4x less |

### The real games on Android

Shown is the frames on screen a second, as Android counts them for the
app. Drawn is the frames the game drew a second, from FastEmu's bench
log; J2ME Loader has no such count. PSS is the memory of the game's
process. Only the first frame and CPU a second show their ranges;
`android.md` has the rest.

| Game | App | First frame, ms | Drawn | Shown | CPU ms/s | PSS, MiB |
| --- | --- | --- | --- | --- | --- | --- |
| Block Fall | FastEmu | 762 (698 to 880) | 19.6 | 19.5 | 98.3 (97.0 to 98.9) | 94.6 |
| Block Fall | J2ME Loader | 804 (663 to 830) | n/a | 19.5 | 35.8 (33.3 to 38.0) | 36.5 |
| BombMan | FastEmu | 707 (622 to 900) | 29.2 | 29.1 | 165.0 (156.4 to 177.7) | 96.6 |
| BombMan | J2ME Loader | 783 (592 to 1729) | n/a | 37.1 | 73.7 (68.0 to 77.6) | 40.7 |
| Shooter | FastEmu | 764 (724 to 831) | 0.0 | none | 0.7 (0.3 to 0.7) | 92.0 |
| Shooter | J2ME Loader | could not install it |  |  |  |  |
| Skocko | FastEmu | 765 (709 to 896) | 1.0 | 1.0 | 5.5 (5.3 to 6.0) | 73.9 |
| Skocko | J2ME Loader | 770 (665 to 818) | n/a | 0.9 | 2.2 (2.0 to 2.3) | 34.3 |
| Star Defender | FastEmu | 885 (650 to 899) | 19.6 | 19.5 | 102.7 (99.7 to 103.8) | 94.3 |
| Star Defender | J2ME Loader | 728 (711 to 1039) | n/a | 19.5 | 40.3 (39.3 to 41.7) | 38.0 |
| Stick Fight | FastEmu | 879 (761 to 1211) | 29.4 | 29.3 | 181.8 (177.3 to 187.9) | 109.5 |
| Stick Fight | J2ME Loader | 794 (596 to 873) | n/a | 29.2 | 71.8 (67.0 to 74.4) | 42.7 |
| Tower Guard | FastEmu | 798 (708 to 868) | 19.6 | 19.5 | 100.8 (98.7 to 101.6) | 95.5 |
| Tower Guard | J2ME Loader | 770 (690 to 945) | n/a | 19.5 | 38.0 (36.7 to 39.3) | 37.0 |
| Traffic Dash | FastEmu | 765 (686 to 907) | 19.6 | 19.5 | 101.3 (98.7 to 106.4) | 95.0 |
| Traffic Dash | J2ME Loader | 736 (666 to 1008) | n/a | 19.5 | 38.8 (38.7 to 41.0) | 37.5 |

- **Shooter**, whose suite is named MobileGame: J2ME Loader could not
  install it. Its converter stopped with `Uncaught translation error:
  aa2: stack: overflow`. FastEmu ran it, and the bench's keys took it to
  its About screen, where it drew no new frames, and FastEmu took 0.7 ms
  a second there, with its window and its sound output at rest.
- **Skocko** draws a new frame once a second, and FastEmu's window shows
  just those.
- **BombMan** drew 29.2 frames a second in FastEmu, under its frame cap,
  as on Windows. J2ME Loader has no cap and showed 37.1. So J2ME Loader
  did more work in it, and still took 2.2 times less processor time.

### Kernels on Android

Time of one repetition, ms. Warm is the median of rounds 2 to 5; cold is
the first repetition. `+/-7` marks a time under 20 steps of the clock.

| Kernel | FastEmu warm | J2ME Loader warm | Warm ratio | Cold ratio |
| --- | --- | --- | --- | --- |
| cpu.int | 14.77 (+/-7) | 14.03 (+/-7) | J2ME Loader 1.1x faster | FastEmu 6.7x faster |
| cpu.call | 17.63 (+/-7) | 1.20 (+/-7) | J2ME Loader 14.7x faster | J2ME Loader 5.1x faster |
| cpu.sieve | 14.10 (+/-7) | 9.69 (+/-7) | J2ME Loader 1.5x faster | about the same |
| cpu.sort | 15.50 (+/-7) | 4.71 (+/-7) | J2ME Loader 3.3x faster | J2ME Loader 2.1x faster |
| cpu.actors | 16.39 (+/-7) | 2.60 (+/-7) | J2ME Loader 6.3x faster | J2ME Loader 2.6x faster |
| cpu.long | 7.48 (+/-7) | 5.22 (+/-7) | J2ME Loader 1.4x faster | J2ME Loader 1.1x faster |
| cpu.float | 14.11 (+/-7) | 23.12 (+/-7) | FastEmu 1.6x faster | FastEmu 1.4x faster |
| cpu.string | 62.91 (+/-7) | 29.04 (+/-7) | J2ME Loader 2.2x faster | J2ME Loader 2.6x faster |
| cpu.collections | 52.30 (+/-7) | 30.25 (+/-7) | J2ME Loader 1.7x faster | J2ME Loader 1.9x faster |
| mem.small | 93.62 (+/-7) | 9.60 (+/-7) | J2ME Loader 9.8x faster | J2ME Loader 4.4x faster |
| mem.arrays | 121.67 (+/-7) | 100.17 (+/-7) | J2ME Loader 1.2x faster | J2ME Loader 1.2x faster |
| mem.gc | 3.68 (+/-7) | 10.78 (+/-7) | FastEmu 2.9x faster | FastEmu 4.0x faster |
| draw.fillrect | 86.29 (+/-7) | 158.19 | FastEmu 1.8x faster | FastEmu 1.7x faster |
| draw.line | 168.79 | 269.25 | FastEmu 1.6x faster | FastEmu 1.6x faster |
| draw.image | 86.04 (+/-7) | 307.25 | FastEmu 3.6x faster | FastEmu 3.5x faster |
| draw.alpha | 267.62 | 154.06 | J2ME Loader 1.7x faster | J2ME Loader 1.9x faster |
| draw.region | 360.25 | 641.00 | FastEmu 1.8x faster | FastEmu 1.8x faster |
| draw.text | 164.25 | 327.75 | not compared | not compared |
| draw.rgb | 223.92 | 1777.25 | FastEmu 7.9x faster | FastEmu 8.1x faster |
| draw.scene | 0.08 (+/-7) | 0.11 (+/-7) | FastEmu 1.4x faster | n/a |

Every CPU and memory kernel printed the same check value in both apps.
Text is not compared: J2ME Loader draws its medium font at 22 pixels,
FastEmu at 14.

The whole kernel run: FastEmu 57326 (57001 to 57933) ms of wall time and 55515 (50680 to 55860) ms of processor time; J2ME Loader 63538 (63383 to 66956) and 70600 (56740 to 71040). That is 0.97 cores in use for FastEmu and
1.11 for J2ME Loader.

### Every game at once on Android

J2ME Loader runs one game at a time, so only FastEmu ran this.

| Measure | FastEmu |
| --- | --- |
| Last first frame, ms | 934 (873 to 1098) |
| CPU ms a second | 558.4 (518.3 to 611.8) |
| PSS, MiB | 151.9 (149.9 to 153.5) |
| Presents a second | 53.2 (51.1 to 56.8) |

All eight together took about five and a half times what one game that
draws 20 frames a second takes alone. The window draws every game's tile
whenever one of them has a new frame, 53 times a second here. On the
page for 0.2.0 the eight took 742.4 ms a second, from 708.4 to 756.7.

### What the Android bench flagged

- Before each start the bench waited for the emulator to quiet to under
  150 busy ms a second, for up to a minute. The load before the starts
  was 71 (20 to 3929) ms a second, and the rest of the emulator took 132
  (25 to 842) while the samples ran. The report does not say which start
  saw the 3929.
- The scene's first paint and the games' first frames came sooner in
  both apps than on the page for 0.2.0, by about a quarter: the
  emulator's own speed, as above.
- FastEmu's whole-run processor time ranged from 50680 to 55860 ms
  across the 4 runs of the kernels, J2ME Loader's from 56740 to 71040.
  The ratios of the kernels come from the MIDlet's own clock, not from
  these.

## Where J2ME Loader is faster

J2ME Loader turns a game's classes into Android's own format when it
installs the game. Android's runtime then runs them, and compiles the
busy parts to machine code as they run, with inlining and fast
allocation. FastEmu runs a game in a virtual machine of its own: it
interprets each method first and compiles it with Cranelift once it is
hot.

FastEmu runs arithmetic about as fast as J2ME Loader, and floating point
1.6 times faster. J2ME Loader was 1.2 to 1.5 times faster at arrays, the
sieve and `long` arithmetic, and faster where code calls methods and
makes objects: 14.7 times in calls, 9.8 times in small objects, 6.3 times
in the actors kernel, 3.3 times in sorting, and 2.2 and 1.7 times in
strings and collections. FastEmu was faster at a full collection, 3.68
ms against 10.78.

Against the page for 0.2.0, the gap closed where the work is calls and
objects:

| Kernel | J2ME Loader faster, 0.2.0 | J2ME Loader faster, 0.3.0 |
| --- | --- | --- |
| cpu.call | 51.4x | 14.7x |
| cpu.actors | 25.5x | 6.3x |
| cpu.sort | 4.2x | 3.3x |
| cpu.string | 3.4x | 2.2x |
| cpu.collections | 3.7x | 1.7x |
| mem.small | 14.0x | 9.8x |
| mem.arrays | 1.6x | 1.2x |

What FastEmu still pays is the list under
[Where MicroEmulator is faster](#where-microemulator-is-faster):
inlining only of methods up to 35 bytes, allocation that goes through
Rust's allocator, and library methods that go through a helper.

In drawing, J2ME Loader was faster at alpha images, 1.7 times. FastEmu
was faster at the other six kernels compared.

In the games, the larger cost is still FastEmu's window, not game code.
In a profile of Block Fall for 0.2.0, after
[#125](https://github.com/fzn0x/FastEmu/issues/125), the window's thread
took 60 percent of the app, and nearly half of that went to Vulkan
calls, which on the emulator pass through a pipe to the computer and
back. Copying each frame into the graphics card's memory and laying out
the window took most of the rest. Since then
[#144](https://github.com/fzn0x/FastEmu/pull/144) has taken the
making of a buffer for each frame out of the window, a tenth of its
processor time in Block Fall. This run did not profile the app again, so
it does not say what the window takes now. A game thread that sleeps
now wakes only when it must
([#143](https://github.com/fzn0x/FastEmu/pull/143)) and reads the clock
once a sleep ([#152](https://github.com/fzn0x/FastEmu/pull/152)); on
the emulator, where each read is a call into the kernel, the second
change saved processor time within the noise of a run.

J2ME Loader also took less memory. Its game process holds the game and
its drawing, and its list of games is in a second process. FastEmu's one
process holds the whole app beside the game: its interface, its library
and its graphics. Counting both of J2ME Loader's processes, it still took
1.7 to 1.8 times less.

## How it was measured on Windows

### The two emulators

- **FastEmu** runs in `xtask bench-run`, a headless runner built from
  the same crates, with the same release settings, as the app. It starts
  games with the app's launcher and the app's sound engine, which mixes
  into a silent output. Games keep the app's frame cap of 60 frames a
  second, as a player gets them. The kernel run lifts the cap.
- **MicroEmulator 2.0.4**, the last release, from 2010, runs headless
  through MeBench, a small wrapper in FastEmu's repository. MeBench sets
  MicroEmulator up as its own headless runner does, and adds a frame
  count, key presses, a screenshot and an end. It opens no window. The
  command is:

  ```text
  java -Djava.awt.headless=true -Duser.home=OUT\me-home\NAME
    -cp ME\microemulator.jar;ME\lib\microemu-jsr-135.jar;ME\lib\microemu-nokiaui.jar;ME\lib\microemu-siemensapi.jar;OUT\mebench-real
    fastemu.bench.MeBench --seconds S --events KEYS --resizableDevice 240 320 GAME.jar
  ```

  `microemulator.jar` alone lacks the Nokia classes that some games
  need, since its manifest names no other jar. Even on the class path,
  MicroEmulator's strict class loading for a JAR does not reach them, so
  BombMan, built on Nokia's `FullCanvas`, ended before its first frame.
  MeBench asks for relaxed class loading, as MicroEmulator uses for a
  MIDlet started by its class name. MeBench keeps saves in
  files, as FastEmu does, in a home folder of its own for each process.
  MicroEmulator's own headless runner keeps them in memory.
- MicroEmulator's development snapshot on GitHub was not measured, only
  the 2.0.4 release.

### What runs

- **The benchmark MIDlet**, made for this. It uses only CLDC 1.1 and
  MIDP 2.0. Its kernels time themselves on the MIDlet's own clock. Each
  kernel runs 5 rounds, and each round repeats it until half a second
  passed. Warm is the median time of one repetition in rounds 2 to 5;
  cold is the very first repetition, before any compiler warmed up.
  - CPU: integer arithmetic, method calls, a sieve, a heap sort, objects
    with virtual calls, 64-bit math, float math, strings, and
    `Hashtable` with `Vector`.
  - Memory: small objects, arrays of mixed sizes, and one full
    collection with a live set to trace.
  - Drawing into a 240x320 image: rectangles, lines, opaque and alpha
    images, rotated regions, text, `drawRGB`, and the scene below.
  - Every CPU and memory kernel prints a check value. Both emulators
    must print the same one, or the report marks it `differs`.
  - An unpaced frame loop: repaint as fast as the emulator lets.
  - A scene of 48 sprites and a line of text at exactly 30 frames a
    second, under FastEmu's cap, so both draw the same frames.
- **Real games**, each for 45 s: Block Fall, BombMan, Shooter, Skocko,
  Star Defender, Stick Fight, Tower Guard and Traffic Dash. They are free
  games; the [compatibility page](/docs/compatibility/#tested-games)
  lists them with their licenses. With `--interpreted`, FastEmu also
  runs each of them with compiling off.
- **All the games at once** for 60 s: FastEmu runs them in one process,
  as its window does; MicroEmulator runs one process for each.
- **A small-heap setting** of MicroEmulator, `-Xms16m -Xmx128m
  -XX:+UseSerialGC`, for the scene and all games at once. Smaller
  settings exist, so this is one setting, not MicroEmulator's best case.
- **With windows**, only when asked: the FastEmu app with every game,
  against one MicroEmulator window for each game. Nobody presses keys,
  so the games stay on their title screens.

### Where each number comes from

| Number | Source | How |
| --- | --- | --- |
| Kernel times | The MIDlet's clock | Milliseconds per repetition, from `System.currentTimeMillis` |
| Start to first frame | The bench's clock | From starting the process to reading its first-frame line, with no window |
| Frames a second | Each emulator's own count | Frames between the two samples |
| Processor time | Windows, per process | Cycles from `QueryProcessCycleTime`, at the rate of a busy thread |
| Memory | Windows, per process | Peak working set, working set and private bytes, at the second sample |
| Other load | Windows, whole system | `GetSystemTimes`, minus the measured processes' `GetProcessTimes` |

The bench reads processor time as cycles because Windows counts its
usual CPU times by the clock tick, and misses most of the short bursts
that game threads run in.

The other load is the one exception. `GetSystemTimes` counts the whole
system's busy time by the clock tick. So the bench takes away the time
of the measured processes, the sampler and the audio engine as Windows
counts it the same way, with `GetProcessTimes`. Their cycles would not
do. In one kernel run, FastEmu ran 984 ms a second by its cycles but
only 637 by the tick, so taking its cycles away hid about 350 ms a
second of other load.

The tick also misses part of a busy thread's time when it moves between
processors, and most of a load that runs in short bursts. On the
computer it was tried on, a busy loop added about 1000 ms a second of
other load when held on one processor. When Windows moved it between
processors, it added from about 250 to 700, on different runs. Each is
over the margin below. But eight threads that each ran 1 ms in every
10 ms used about 510 ms a second by their cycles, and under 100 by the
tick. The flag can miss a load like that.

Start to first frame has no window in it. The app's window and its
graphics start are not counted.

Working set is the memory in RAM. Private bytes is what a process
reserved for itself. A Java virtual machine reserves a large heap at
start on a computer with much RAM, so its private bytes look large
while its working set stays modest. The results give both.

### Fair rules

- Both emulators run the same JAR on a 240x320 screen with Nokia's key
  codes. A full-screen game draws on 240x320 on both. A screen that is
  not full screen is 176x176 on MicroEmulator, so the report shows the
  size each game drew on, saves a picture of each, and leaves a game
  out of the ratios when its screen or its state differs.
- Both get the same keys at the same times after the game's first
  frame: the arrows and fire, never the digits, so the game actions are
  the same too. MicroEmulator gives 2, 4, 5, 6 and 8 no game action.
- FastEmu holds a game to 60 frames a second; MicroEmulator does not.
  So the report gives the frame rate beside every processor time, and
  the processor time of one frame. It compares processor times only
  when the two frame rates are within 5 percent. An optional row runs
  MicroEmulator capped as well (`--me-max-fps`).
- Both emulators make sound. FastEmu mixes into a silent output.
  MicroEmulator plays on the speakers, which are muted for the run. The
  Windows audio engine (`audiodg.exe`) is sampled too and shown beside
  the rows.
- MicroEmulator runs with the JVM's defaults, as `java -jar` gives a
  player. The cold column shows the compiler warming up.
- FastEmu makes machine code on a compile thread of its own, beside the
  game. The bench counts the processor time of every thread of a
  process, so that thread's time is in FastEmu's numbers, as the Java
  virtual machine's compiler threads are in MicroEmulator's.
- The two clocks differ. FastEmu's is precise; Java's can step 16 ms on
  Windows. The MIDlet measures its clock's step, and the report marks a
  time under 20 steps as within one step.
- Error counts are not compared: MicroEmulator counts every line a game
  writes to `System.err`, FastEmu counts uncaught exceptions.

### Runs and a quiet machine

Each measurement runs 4 times. In each pair, FastEmu and MicroEmulator
take turns going first, so each goes first equally often. Before each
measurement the bench waits until the computer is quiet: other load
under the idle baseline, measured for 20 s at the start, plus 100 ms of
processor time a second. It waits a minute at most and records the
load. Each number is the median of the runs, with the smallest and the
largest. A measurement is flagged as noisy when the other load during
it passed that threshold, and a number when its runs spread more than
15 percent from the median. `bench.md` gives the other load during the
measurements and just before them. An idle baseline over 1000 ms a
second, one processor's time, is flagged too: the computer was busy
before the bench began, and the flag cannot see load on top of what was
already there.

For a run, put the computer on mains power and in its best performance
mode, pause browsers, editors, chat, OneDrive and Windows Update, and
mute the speakers.

## How it was measured on Android

### The two apps

- **FastEmu**: its Android app, the release build for x86_64, with its
  bench log turned on by `setprop log.tag.FastEmuBench DEBUG` before it
  starts. The log writes to logcat what the bench cannot see from
  outside: each game's first frame, its frame count once a second, what
  it prints and how it ended. Its part of
  [Building the Android app](/docs/building-android/) has the lines.
- **J2ME Loader 1.9.0**, the open release from its GitHub page, checked
  by its SHA-256. It installs a game by converting its classes to
  Android's format, once for each JAR, before the runs. The bench writes
  the settings J2ME Loader gives a new game as the game's `config.json`,
  so the game starts straight from the shell, with no settings screen.
- Both are installed fresh, with every permission they ask for, and
  compiled ahead of time with `cmd package compile -m speed -f`.

### What runs on Android

- The same benchmark MIDlet as on Windows: its kernels, and its scene at
  30 frames a second.
- The same real games, each for 45 s, sampled at 10 s and at 40 s.
- Every game at once, for 60 s, sampled at 15 s and at 55 s, on FastEmu
  only.
- Each JAR reaches both apps the same way. The bench pushes it to the
  emulator's Downloads folder and opens it by its `content://` address,
  with read permission, as a file manager would, with no tap. FastEmu
  starts the game it is handed. J2ME Loader converts it once, and the
  bench then starts the installed game.
- Before each start, the bench stops both apps and clears FastEmu's data
  and J2ME Loader's saves of the game, so nothing carries over from one
  measurement to the next.

### Where each Android number comes from

| Number | Source | How |
| --- | --- | --- |
| Kernel times | The MIDlet's clock | As on Windows, read from FastEmu's bench log and J2ME Loader's `System.out` in logcat |
| Start to first paint, scene | logcat | From Android's line that starts the app's activity to the MIDlet's first paint, on the same clock |
| First frame, real games | SurfaceFlinger | From the activity's start to the first frame of the app on screen; in FastEmu, the first after its bench log's first frame, since its window shows its library before |
| Frames shown | SurfaceFlinger | `dumpsys SurfaceFlinger --timestats`: the app's frames on screen between the two samples |
| Frames drawn | FastEmu's bench log | The game's frame count between the two samples |
| Processor time | `/proc/PID/stat` | The game process's user and system time between the two samples |
| Memory | `dumpsys meminfo`, `/proc/PID/status` | PSS of the game's process at the second sample, and its peak resident set, `VmHWM` |
| Other load | `/proc/stat` | The emulator's busy time, minus the game's process |

PSS counts a process's own memory and its share of what it shares with
other processes. It is the measure Android uses itself. J2ME Loader runs
a game in a process of its own, beside its main one; FastEmu runs games
in its app's one process. The tables give the game's process, and J2ME
Loader's main process beside it.

### Fair rules on Android

- Both apps run the same JAR on a 240x320 screen. The MIDlet printed the
  same size in both.
- Both get the same keys at the same times after the game's first frame,
  through `input keyevent`: the arrows, and Enter as fire. Both apps map
  these keys the same way.
- FastEmu holds a game to 60 frames a second; J2ME Loader, with no frame
  limit, does not. The table gives the frames beside the processor time.
- Both draw on the computer's graphics card, through the emulator. Its
  time there is outside the emulator's counters, for both apps.
- Each measurement runs 4 times. FastEmu and J2ME Loader take turns going
  first.

### Runs and a quiet emulator

Before each start, the bench waits until the emulator's processors are
quiet, under 150 busy ms a second, for up to a minute, and records the
load. `android.md` gives the load before the starts and the rest of the
emulator's load during the samples. The emulator's time on the computer
is not measured: the numbers come from inside it.

## Run it yourself on Windows

You need Windows, a JDK 17 (any Java 8 or newer runs MicroEmulator),
Rust, and about 90 minutes. In PowerShell, download MicroEmulator 2.0.4
and check it:

```powershell
New-Item -ItemType Directory -Force C:\bench\microemu | Out-Null
curl.exe -L -o C:\bench\microemu\microemulator-2.0.4.zip https://downloads.sourceforge.net/project/microemulator/microemulator/2.0.4/microemulator-2.0.4.zip
(Get-FileHash C:\bench\microemu\microemulator-2.0.4.zip).Hash
# 8BEA86083AB1F6AADA2BF22FD2ACBC4F16921E77F60B0F4660871CC371272A75
Expand-Archive C:\bench\microemu\microemulator-2.0.4.zip C:\bench\microemu
```

Put the JARs of the games to run in `C:\bench\games`. Then build the
release tools and run the bench from the repository:

```powershell
cargo build --release --locked -p xtask -p fastemu
$x = '.\target\release\xtask.exe'
$me = 'C:\bench\microemu\microemulator-2.0.4'
& $x bench --build-only --microemu $me --out C:\bench\out
& $x bench --microemu $me --games C:\bench\games --out C:\bench\out
```

The second run takes about 20 minutes a run, 4 runs, plus the quiet
waits. It writes `bench.md` and `bench.json` to the output folder, with
a screenshot of each game on each emulator. Read the problems at the
end of `bench.md` before you trust a number.

The output folder must be new, empty, or one the bench wrote before.
The bench clears folders such as `data` and `logs` in it, so it refuses
a folder that holds other files.

- `--fastemu-only` measures FastEmu alone, with no MicroEmulator.
- `--interpreted` runs FastEmu's kernels and each game a second time
  with compiling off, `FASTEMU_JIT=0`, right after the compiled run.
  `bench.md` then has a table of each CPU and memory kernel compiled and
  interpreted, and flags a kernel whose check differs between them. Each
  game gets a row interpreted beside its compiled one, and a table gives
  its frame rate, processor time a frame and peak working set in both
  modes, so a game that compiling costs more than it gains shows there.
  It adds at least 7 minutes a run: 45 seconds a game, and the kernels.
- `--runs N` changes the number of runs.
- If MicroEmulator rejects a class with `VerifyError`, add
  `--me-jvm-arg -XX:+UnlockDiagnosticVMOptions --me-jvm-arg
  -XX:-BytecodeVerificationRemote`; JDK 17 refuses the second without
  the first. If it cannot load images without a display, add
  `--me-no-headless-awt`; it still opens no window. Each applies to
  every MicroEmulator process of the run, and `bench.md` lists it.
- `--windows --app .\target\release\fastemu.exe` measures the app and
  MicroEmulator's own windows instead. It opens windows, so do not touch
  the mouse while it runs. It refuses to start while FastEmu is open,
  since it adds the games to the app's library. It backs up
  `library.json` and `settings.json` and puts them back after. If it is
  stopped part way, the backup stays in `app-config-backup` in the
  output folder, and the next run says how to put it back.

**MicroEmulator runs a game as an ordinary Java program, with all your
rights on the computer: it has no sandbox.** Run only games you trust in
it. FastEmu runs games in a virtual machine of its own, which reaches
only what FastEmu gives it.

## Run it yourself on Android

You need the Android SDK's emulator and platform tools, an x86_64 system
image of Android 15, a JDK 17, Rust, and about 90 minutes. The bench runs
wherever the emulator does. Make the AVD once, from the SDK's
`cmdline-tools/latest/bin`:

```sh
sdkmanager "emulator" "platform-tools" "system-images;android-35;google_apis_playstore;x86_64"
avdmanager create avd -n Pixel_8_API_35 \
  -k "system-images;android-35;google_apis_playstore;x86_64" -d pixel_8
```

FastEmu's APK must have the bench log. Every build from main has it, and
so does every release from 0.2.0 on; 0.1.1 has none. To build one for
the emulator, as [Building the Android app](/docs/building-android/)
says:

```sh
cargo ndk -t x86_64 -P 31 -o android/app/src/main/jniLibs \
  build --release -p fastemu-android
(cd android && ./gradlew assembleRelease -Pfastemu.skipCargo)
```

Download J2ME Loader 1.9.0 and check it. The bench checks it too, and
refuses any other file:

```sh
curl -L -o J2ME_Loader-1.9.0-open-release.apk \
  https://github.com/nikita36078/J2ME-Loader/releases/download/1.9.0/J2ME_Loader-1.9.0-open-release.apk
sha256sum J2ME_Loader-1.9.0-open-release.apk
# 32f0cf8124d3e608e583799d604cbd7815a790e746f5c49ebd79e13247c85c96
```

Put the JARs of the games to run in a folder, here `~/bench/games`. Then
build the bench and run it from the repository:

```sh
cargo build --release --locked -p xtask
./target/release/xtask bench --android \
  --fastemu-apk android/app/build/outputs/apk/release/app-release.apk \
  --j2meloader-apk J2ME_Loader-1.9.0-open-release.apk \
  --games ~/bench/games --out ~/bench/out
```

The bench starts the emulator itself, with no window, on port 5580, and
stops it at the end. It refuses to start while another emulator uses
that port. It starts the AVD read-only, so the AVD stays as it was, and
both apps are installed fresh each time. It writes `android.md` and
`android.json` to `android` in the output folder, with the logcat of
each measurement and a screenshot of each game in each app. Read the load and the
problems at the end of `android.md` before you trust a number.

- `--avd NAME` names another AVD. Its numbers are then its own.
- `--gpu MODE` gives the emulator another `-gpu` mode. `host` draws on
  the computer's graphics card; `swiftshader_indirect` draws on its
  processor, for a computer without a graphics card the emulator can
  use, and counts that drawing outside both apps.
- `--sdk DIR` names the SDK. Without it, the bench looks in
  `ANDROID_HOME`, `ANDROID_SDK_ROOT` and the SDK's usual folders.
- `--runs N` changes the number of runs.

## Not measured

- A phone. The Android numbers come from an x86_64 emulator on a desktop
  processor; a phone's Arm processor and its heat give other numbers.
- macOS and Linux.
- A cold disk cache: the bench runs each emulator once first, so files
  are in memory.
- Time on the graphics card.
