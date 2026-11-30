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
| Date | 2026-11-29, from 08:36 to 10:12 UTC |
| FastEmu | main at commit `a2b80bb`, with the compiler of issues [#114](https://github.com/fzn0x/FastEmu/issues/114) and [#115](https://github.com/fzn0x/FastEmu/issues/115), the release build, with the sound engine on a silent output |
| MicroEmulator | 2.0.4, headless through MeBench, relaxed class loading, the JVM's default options |
| Java | Java SE 21.0.2, HotSpot 64-Bit Server VM |
| Processor | Intel Core i7-12700F, 12 cores, 20 logical processors |
| Memory | 31.8 GB |
| Windows | Windows 11 Pro, build 22621, the Balanced power plan |
| Load | idle baseline 653 ms a second; other load during the measurements 625 (329 to 3480) |

Each number is the median of the 4 runs, with the smallest and the
largest in brackets. Times are in milliseconds and memory in MiB.

### In short

- **Start.** FastEmu showed a game's first frame 2.6 to 7.6 times
  sooner: 30 to 88 ms against 226 to 261 ms in the six games compared.
- **Memory.** In the six games compared, one game took 47 to 61 MiB of
  RAM in FastEmu and 67 to 193 MiB in MicroEmulator, 1.3 to 3.9 times
  more. All eight games at once took 99 MiB in FastEmu and 800 MiB in
  MicroEmulator's eight processes, or 684 MiB with the small heap.
- **Processor time in real games.** At the same frame rate, FastEmu used
  less processor time in all five games compared, 1.2 to 6.5 times
  less. Stick Fight comes closest: 24.6 ms a second against 28.8. All
  eight at once used 56.9 ms a second in FastEmu and 209.1 in
  MicroEmulator.
- **Game code.** FastEmu now compiles the methods a game runs most to
  machine code. Compiled, the CPU kernels ran 1.1 to 21.2 times faster
  than in FastEmu's interpreter, and FastEmu ran floating point 2.5
  times faster than MicroEmulator. MicroEmulator was still faster in the
  other eight: 1.1 times in integer arithmetic, 1.9 to 2.4 times in
  arrays, sorting and `long` arithmetic, and 4.1 to 48.4 times in method
  calls, objects, strings and collections. See
  [Where MicroEmulator is faster](#where-microemulator-is-faster).
- **Drawing.** FastEmu was faster in six of the eight drawing kernels,
  1.3 to 7.0 times, and MicroEmulator at text, 1.7 times. Lines took
  about the same.

### Headline

| Measure | FastEmu | MicroEmulator | Ratio |
| --- | --- | --- | --- |
| Start to first frame, scene, ms | 31 (28 to 35) | 291 (215 to 355) | FastEmu 9.4x faster |
| Real games, start to first frame | see below | see below | FastEmu 2.6x to 7.6x faster in 6 |
| Real games, CPU at the same frame rate | see below | see below | FastEmu 1.2x to 6.5x less in 5 |
| Real games, peak working set | see below | see below | FastEmu 1.3x to 3.9x less in 6 |
| Scene at 30 fps, CPU ms a second | 7.1 (6.8 to 7.2) | 11.9 (11.9 to 12.4) | FastEmu 1.7x less |
| Scene, peak working set, MiB | 31.6 (26.5 to 36.9) | 76.5 (76.4 to 76.5) | FastEmu 2.4x less |
| Scene, private bytes, MiB | 18.6 (18.4 to 18.7) | 626.7 (626.4 to 626.9) | FastEmu 33.6x less |
| Scene, peak working set, MiB, MicroEmulator small heap | 31.6 (26.5 to 36.9) | 72.1 (72.0 to 72.2) | FastEmu 2.3x less |
| Eight at once, peak working set, MiB (MicroEmulator: sum of 8 processes) | 98.5 (94.6 to 103.4) | 800.0 (792.0 to 812.0) | FastEmu 8.1x less |
| Eight at once, private bytes, MiB (MicroEmulator: sum) | 85.0 (82.7 to 86.7) | 5063.1 (5053.6 to 5076.7) | FastEmu 59.6x less |
| Eight at once, CPU ms a second | 56.9 (55.6 to 57.5) | 209.1 (189.1 to 219.4) | FastEmu 3.7x less |
| CPU kernels, warm | see below | see below | MicroEmulator 1.1x to 48.4x faster in 8; FastEmu 2.5x faster in 1 |
| CPU kernels, cold | see below | see below | MicroEmulator 1.1x to 19.7x faster in 7; FastEmu 1.1x to 1.9x faster in 2 |
| Memory kernels, warm | see below | see below | MicroEmulator 4.5x to 56.2x faster in 2; FastEmu 3.8x faster in 1 |
| Drawing kernels, warm | see below | see below | FastEmu 1.3x to 7.0x faster in 6; MicroEmulator 1.7x faster in 1; about the same in 1 |
| Drawing kernels, cold | see below | see below | FastEmu 1.2x to 6.5x faster in 5; MicroEmulator 1.2x to 1.3x faster in 2 |
| Unpaced frame loop, frames a second | 17872.7 (17693.3 to 18209.7) | 7753.2 (7389.7 to 7801.0) | FastEmu 2.3x more frames |
| Kernel run, cores in use (CPU time over wall time) | 0.99 (0.98 to 1.00) | 1.03 (1.03 to 1.03) | about the same |

### The real games

CPU is processor time. Peak WS is the most RAM the process held;
private is what it reserved for itself. For all at once, the first
frame is when the last game showed its first, and MicroEmulator's
numbers are the sums of its processes. To keep the table narrow, only
the first frame and CPU a second show their ranges; `bench.md` has the
rest.

| Game | Emulator | First frame, ms | fps | CPU ms/s | CPU ms/frame | Peak WS, MiB | Private, MiB | Screen |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Scene, 30 fps | FastEmu | 31 (28 to 35) | 30.0 | 7.1 (6.8 to 7.2) | 0.24 | 31.6 | 18.6 | 240x320 |
| Scene, 30 fps | MicroEmulator | 291 (215 to 355) | 30.0 | 11.9 (11.9 to 12.4) | 0.40 | 76.5 | 626.7 | 240x320 |
| Scene, 30 fps | MicroEmulator, small heap | 220 (212 to 235) | 30.0 | 11.5 (10.8 to 11.8) | 0.38 | 72.1 | 54.7 | 240x320 |
| Block Fall | FastEmu | 55 (48 to 90) | 19.9 | 5.9 (5.4 to 6.2) | 0.30 | 47.1 | 33.1 | 240x320 |
| Block Fall | MicroEmulator | 228 (216 to 237) | 19.1 | 28.3 (25.3 to 38.9) | 1.48 | 91.0 | 634.6 | 240x320 |
| BombMan | FastEmu | 30 (28 to 31) | 29.7 | 17.0 (16.5 to 17.2) | 0.57 | 49.0 | 35.0 | 240x320 |
| BombMan | MicroEmulator | 228 (223 to 230) | 39.6 | 70.5 (66.4 to 73.1) | 1.78 | 193.0 | 637.4 | 240x320 |
| Shooter | FastEmu | 35 (30 to 41) | 0.0 | 1.8 (1.7 to 2.0) | n/a | 44.9 | 31.8 | 240x320 |
| Shooter | MicroEmulator | 214 (204 to 227) | 0.0 | 1.1 (1.0 to 1.1) | n/a | 57.4 | 625.1 | 176x176 |
| Skocko | FastEmu | 33 (29 to 36) | 1.0 | 1.9 (1.9 to 2.0) | 1.94 | 31.1 | 18.4 | 240x320 |
| Skocko | MicroEmulator | 221 (217 to 239) | 1.0 | 1.6 (1.6 to 4.3) | 1.58 | 58.9 | 626.3 | 176x176 |
| Star Defender | FastEmu | 78 (50 to 97) | 19.9 | 6.1 (5.9 to 6.4) | 0.31 | 50.8 | 33.7 | 240x320 |
| Star Defender | MicroEmulator | 236 (214 to 309) | 19.7 | 21.6 (20.8 to 24.5) | 1.10 | 89.7 | 629.8 | 240x320 |
| Stick Fight | FastEmu | 61 (57 to 66) | 30.0 | 24.6 (22.8 to 25.8) | 0.82 | 60.5 | 47.1 | 240x320 |
| Stick Fight | MicroEmulator | 244 (242 to 266) | 29.3 | 28.8 (27.1 to 31.7) | 0.98 | 106.2 | 636.5 | 240x320 |
| Tower Guard | FastEmu | 88 (50 to 129) | 19.9 | 6.5 (6.2 to 6.7) | 0.33 | 48.2 | 34.3 | 240x320 |
| Tower Guard | MicroEmulator | 226 (214 to 233) | 19.2 | 42.6 (40.5 to 48.4) | 2.21 | 89.8 | 629.5 | 240x320 |
| Traffic Dash | FastEmu | 58 (56 to 73) | 19.9 | 7.1 (6.2 to 7.6) | 0.36 | 51.1 | 34.8 | 240x320 |
| Traffic Dash | MicroEmulator | 261 (210 to 276) | 19.2 | 12.4 (11.0 to 13.1) | 0.64 | 66.6 | 628.7 | 240x320 |
| All at once | FastEmu | 76 (70 to 78) | 140.3 | 56.9 (55.6 to 57.5) | 0.41 | 98.5 | 85.0 | 240x320 |
| All at once | MicroEmulator | 487 (477 to 512) | 147.1 | 209.1 (189.1 to 219.4) | 1.42 | 800.0 | 5063.1 | 176x176, 240x320 |
| All at once | MicroEmulator, small heap | 483 (471 to 499) | 147.2 | 177.7 (167.5 to 198.4) | 1.21 | 684.1 | 503.6 | 176x176, 240x320 |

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

Compiling costs a game processor time while it compiles, on the game's
own thread. A first build of the compiler compiled every method after
1000 calls, at any length. In this bench Stick Fight then took 32.1 ms
a second and 96 MiB at its peak, more than it took interpreted. Its
main loop alone, 3278 instructions, took 145 ms to compile. In this run
FastEmu left methods of more than 500 instructions interpreted, and it
makes a method hot only after 10000 calls, as HotSpot's server compiler
counts them, so a method that runs once a frame waits minutes. Stick
Fight took 24.6 ms a second here and 60.5 MiB at its peak. Since this
run, methods of up to 2000 instructions compile, those over 500 with
Cranelift's single-pass register allocator, which compiles them about
twice as fast, and Cranelift's part of every compile runs on a compile
thread of its own, so the game's thread waits only for FastEmu's part.

### CPU kernels

Time of one repetition, ms. Warm is the median of rounds 2 to 5; cold is
the first repetition. `+/-S` marks a time under 20 steps of the clock:
it is within S ms of the true time.

| Kernel | FastEmu warm | FastEmu cold | MicroEmulator warm | MicroEmulator cold | Warm ratio |
| --- | --- | --- | --- | --- | --- |
| cpu.int | 14.46 (14.37 to 14.54) | 15 (+/-1) | 13.55 (13.51 to 13.66) | 16 (+/-2) | MicroEmulator 1.1x faster |
| cpu.call | 60.47 (58.44 to 61.51) | 59 | 2.27 (2.26 to 2.29) | 3 (+/-2) | MicroEmulator 26.7x faster |
| cpu.sieve | 11.73 (11.62 to 12.34) | 13 (+/-1) | 6.11 (6.02 to 6.22) | 12 (+/-2) | MicroEmulator 1.9x faster |
| cpu.sort | 19.95 (19.35 to 20.28) | 24 | 8.36 (8.28 to 8.41) | 12 (+/-2) | MicroEmulator 2.4x faster |
| cpu.actors | 64.56 (64.31 to 66.25) | 73 | 1.33 (1.27 to 1.40) | 5 (+/-2) | MicroEmulator 48.4x faster |
| cpu.long | 7.45 (6.80 to 8.02) | 8 (+/-1) | 3.93 (3.85 to 3.95) | 6 (+/-2) | MicroEmulator 1.9x faster |
| cpu.float | 9.19 (9.04 to 9.34) | 11 (+/-1) | 22.71 (22.63 to 22.84) | 21 (+/-2) | FastEmu 2.5x faster |
| cpu.string | 101.90 (99.00 to 106.00) | 114 | 10.87 (10.86 to 10.90) | 19 (+/-2) | MicroEmulator 9.4x faster |
| cpu.collections | 119.65 (114.00 to 128.12) | 121 | 29.29 (28.81 to 29.65) | 40 | MicroEmulator 4.1x faster |

### Memory kernels

Time of one repetition, ms; `mem.gc` is one full collection.

| Kernel | FastEmu warm | FastEmu cold | MicroEmulator warm | MicroEmulator cold | Warm ratio |
| --- | --- | --- | --- | --- | --- |
| mem.small | 147.81 (145.75 to 151.88) | 150 | 2.63 (2.52 to 2.88) | 6 (+/-2) | MicroEmulator 56.2x faster |
| mem.arrays | 62.30 (58.83 to 69.92) | 89 | 13.79 (13.18 to 16.82) | 18 (+/-2) | MicroEmulator 4.5x faster |
| mem.gc | 2.99 (2.81 to 3.40) | 3 (+/-1) | 11.43 (11.23 to 11.79) | 13 (+/-2) | FastEmu 3.8x faster |

Every CPU and memory kernel printed the same check value on both
emulators, compiled and interpreted.

### Compiled and interpreted

The same kernels on FastEmu with compiling on, the default, and with
`FASTEMU_JIT=0`, which leaves everything to the interpreter. Compiled
code was 1.1 to 21.2 times faster in ten of the twelve, and about the
same in `mem.arrays` and `mem.gc`.

| Kernel | Compiled warm | Compiled cold | Interpreted warm | Interpreted cold | Warm ratio |
| --- | --- | --- | --- | --- | --- |
| cpu.int | 14.46 (14.37 to 14.54) | 15 (+/-1) | 258.38 (255.00 to 284.25) | 259 | compiled 17.9x faster |
| cpu.call | 60.47 (58.44 to 61.51) | 59 | 90.92 (90.42 to 102.80) | 90 | compiled 1.5x faster |
| cpu.sieve | 11.73 (11.62 to 12.34) | 13 (+/-1) | 112.65 (108.30 to 119.80) | 113 | compiled 9.6x faster |
| cpu.sort | 19.95 (19.35 to 20.28) | 24 | 128.88 (127.00 to 130.62) | 138 | compiled 6.5x faster |
| cpu.actors | 64.56 (64.31 to 66.25) | 73 | 144.06 (143.50 to 144.62) | 143 | compiled 2.2x faster |
| cpu.long | 7.45 (6.80 to 8.02) | 8 (+/-1) | 157.94 (157.50 to 162.75) | 160 | compiled 21.2x faster |
| cpu.float | 9.19 (9.04 to 9.34) | 11 (+/-1) | 166.92 (165.38 to 170.58) | 168 | compiled 18.2x faster |
| cpu.string | 101.90 (99.00 to 106.00) | 114 | 110.55 (108.50 to 116.80) | 116 | compiled 1.1x faster |
| cpu.collections | 119.65 (114.00 to 128.12) | 121 | 126.70 (123.30 to 128.88) | 138 | compiled 1.1x faster |
| mem.small | 147.81 (145.75 to 151.88) | 150 | 167.29 (163.25 to 170.42) | 160 | compiled 1.1x faster |
| mem.arrays | 62.30 (58.83 to 69.92) | 89 | 63.28 (56.72 to 74.79) | 107 | about the same |
| mem.gc | 2.99 (2.81 to 3.40) | 3 (+/-1) | 2.96 (2.67 to 3.25) | 4 (+/-1) | about the same |

The kernels that gain least spend their time outside the game's own
code: strings and collections in the library's native code, small
objects and arrays in the heap's allocation, which compiled code still
calls as the interpreter does, and a collection in the collector.

### Drawing kernels

Time of one repetition, ms, into a 240x320 image.

| Kernel | FastEmu warm | FastEmu cold | MicroEmulator warm | MicroEmulator cold | Warm ratio |
| --- | --- | --- | --- | --- | --- |
| draw.fillrect | 91.79 (90.75 to 93.50) | 92 | 248.00 (229.83 to 258.00) | 245 | FastEmu 2.7x faster |
| draw.line | 181.67 (180.00 to 187.00) | 184 | 179.33 (165.50 to 190.00) | 156 | about the same |
| draw.image | 89.88 (88.83 to 90.50) | 107 | 118.10 (111.60 to 121.70) | 125 | FastEmu 1.3x faster |
| draw.alpha | 175.17 (171.17 to 180.67) | 174 | 293.50 (283.50 to 301.50) | 302 | FastEmu 1.7x faster |
| draw.region | 231.58 (223.50 to 240.67) | 232 | 667.00 (663.00 to 673.50) | 682 | FastEmu 2.9x faster |
| draw.text | 179.67 (177.17 to 187.67) | 180 | 107.15 (105.20 to 124.05) | 142 | MicroEmulator 1.7x faster |
| draw.rgb | 141.19 (139.25 to 142.62) | 144 | 994.25 (969.00 to 1034.00) | 940 | FastEmu 7.0x faster |
| draw.scene | 0.05 (0.04 to 0.06) | 0 (+/-1) | 0.11 (0.10 to 0.11) | 0 (+/-2) | FastEmu 2.3x faster |

### The kernel run

| Emulator | Screen | Clock step, ms | CPU time, ms | Wall time, ms | Cores in use | Unpaced frames a second |
| --- | --- | --- | --- | --- | --- | --- |
| FastEmu | 240x320 | 1 | 56922 (56803 to 57145) | 57868 (56989 to 57912) | 0.99 (0.98 to 1.00) | 17872.7 (17693.3 to 18209.7) |
| FastEmu, interpreted | 240x320 | 1 | 59706 (59341 to 60206) | 60495 (59995 to 60995) | 0.99 (0.98 to 0.99) | 16662.8 (16254.2 to 16862.7) |
| MicroEmulator | 240x320 | 2 | 60363 (60176 to 60715) | 58537 (58256 to 59114) | 1.03 (1.03 to 1.03) | 7753.2 (7389.7 to 7801.0) |

### What the bench flagged

- In the fourth run, other work started on the computer, and 21 of its
  25 measurements ran while the other load passed the threshold, at 858
  to 1289 ms a second. Twelve more in runs 1 to 3 did, at 776 to 3480.
  The
  medians of all four runs are within 3 percent of the medians of runs 1
  to 3 for every FastEmu row, and within 9 percent for MicroEmulator's,
  and no ratio above changes with run 4 left out.
- Processor time spread more than 15 percent in three rows: Block Fall
  and Skocko on MicroEmulator, from 25.3 to 38.9 and from 1.6 to 4.3 ms
  a second, and Shooter on FastEmu, from 1.7 to 2.0.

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
a time, with every call, allocation and library method going through
the virtual machine's own Rust code.

So FastEmu now runs arithmetic about as fast as MicroEmulator, and
floating point 2.5 times faster: 9.19 ms against 22.71 a repetition. In
integer arithmetic MicroEmulator was 1.1 times faster, in arrays,
sorting and `long` arithmetic 1.9 to 2.4 times. Where code calls methods
and makes objects, it was far faster: 26.7 times in calls, 48.4 times in
the actors kernel, 9.4 times in strings, 4.1 times in collections, and
56.2 and 4.5 times in making small objects and arrays. FastEmu was
faster at a full collection: 2.99 ms against 11.43. The next steps are
issues of FastEmu's
[v0.3.0](https://github.com/fzn0x/FastEmu/milestone/4): calls between
compiled methods and inlining, allocation in compiled code, and the
library's own classes.

In drawing, MicroEmulator was faster at text, 1.7 times. Lines took
about the same.

A game that draws a few sprites a frame and then sleeps until the next
one spends little time in such loops. For it, the costs that show are
starting up, memory, and the processor time a frame takes, and there
FastEmu used less in all five games compared. Stick Fight comes
closest: 24.6 ms a second against 28.8. A game that makes many objects
or calls many small methods each frame can still cost more on FastEmu.

The Java virtual machine's compiler and garbage collector run on other
cores beside the game, and the bench counts the processor time of every
thread. In the kernel run, that came to 1.03 cores in use against
FastEmu's 0.99.

## Results on Android

FastEmu's Android app and J2ME Loader ran the same JARs on one Android
emulator, 4 runs of each measurement, with no window on the computer and
no tap.

| What | Value |
| --- | --- |
| Date | 2026-11-29, from 12:55 to 14:17 UTC |
| FastEmu | main at commit `c9defe6`, with the compiler of issues [#114](https://github.com/fzn0x/FastEmu/issues/114) and [#115](https://github.com/fzn0x/FastEmu/issues/115) and the window and sound changes of [#124](https://github.com/fzn0x/FastEmu/issues/124) and [#125](https://github.com/fzn0x/FastEmu/issues/125), the release build for x86_64 |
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
  took 111 to 205 ms of processor time a second, and J2ME Loader 39 to
  88: 2.3 to 2.9 times less. On Skocko's still screen FastEmu took 6.3,
  and J2ME Loader 2.3.
- **What changed.** Before
  [issue #108](https://github.com/fzn0x/FastEmu/issues/108), FastEmu's
  window redrew at every refresh of the display while a game ran, and
  enlarged each new frame on the processor: 900 to 1040 ms a second in
  the same games, about a whole core. Issues #108 and
  [#110](https://github.com/fzn0x/FastEmu/issues/110) made it draw only
  when a game has something new, with fewer graphics calls a frame, and
  issue #124 made every screen upload at the game's own size. Issue #125
  then took out work the emulator makes dear: on it each precise read of
  the clock is a call into its kernel, 7 to 100 µs. The window draws a
  frame at once instead of waiting for a vsync that draws nothing, the
  mixer reads no clock while nothing plays, and the sound output pauses
  after 2 s of quiet. In runs of main and #125 side by side, that took 8
  to 20 percent off the moving games, and Skocko's still screen went
  from 14.2 ms a second to 6.3 here.
- **Across runs.** The emulator itself is not the same from one run to
  the next: J2ME Loader took 13 to 32 percent more in the moving games
  here than in the run of 2026-11-28 that this page showed before. So
  each change is measured side by side with the code before it, and the
  ratios between the two apps of one run are what this page compares.
- **Frames shown.** FastEmu shows nearly every frame a game draws: 29.3
  of Stick Fight's 29.3 a second, and 29.1 of BombMan's 29.2. In the
  games that draw 20 frames a second, both apps showed 19.5.
- **Start.** The first frame came about as soon in both apps, 997 to
  1108 ms after the start in FastEmu and 924 to 1100 in J2ME Loader:
  J2ME Loader 1.1 times sooner in BombMan and Skocko, FastEmu 1.1 times
  sooner in Star Defender, and the same in the other four. The scene's
  first paint came 1.4 times sooner in J2ME Loader: 690 ms against 971.
- **Memory.** J2ME Loader's game process took 2.2 to 2.6 times less: 35
  to 41 MiB against 75 to 108. It keeps its list of games in a second
  process of about 17 MiB, and with both it still took 1.5 to 1.9 times
  less. Every game at once took 151 MiB in FastEmu; J2ME Loader runs one
  game at a time.
- **Game code.** FastEmu now compiles the methods a game runs most to
  machine code on Android too. It ran floating point 1.6 times faster
  than J2ME Loader, integer arithmetic about as fast, and arrays and
  `long` arithmetic 1.2 to 1.3 times slower. Where code calls methods
  and makes objects, J2ME Loader was still 3.4 to 51.4 times faster. On
  the very first repetition FastEmu was 7.4 times faster at integer
  arithmetic, before Android's own compiler had warmed up. In the run of
  2026-11-28, before the compiler, J2ME Loader was 5.1 to 146 times
  faster in every CPU kernel. See
  [Where J2ME Loader is faster](#where-j2me-loader-is-faster).
- **Drawing.** FastEmu was faster in six of the seven drawing kernels
  compared, 1.6 to 8.6 times. J2ME Loader drew alpha images 1.8 times
  faster.

### The scene on Android

The scene draws 30 frames a second, and FastEmu's window showed them
all.

| Measure | FastEmu | J2ME Loader | Ratio |
| --- | --- | --- | --- |
| Start to first paint, ms | 971 (940 to 1027) | 690 (627 to 859) | J2ME Loader 1.4x sooner |
| Frames shown a second | 30.1 (29.8 to 30.2) | 29.9 (29.9 to 30.0) | about the same |
| CPU ms a second | 177.1 (163.9 to 209.4) | 61.2 (57.0 to 67.7) | J2ME Loader 2.9x less |
| PSS of the game's process, MiB | 76.0 (75.0 to 76.2) | 36.6 (35.4 to 37.2) | J2ME Loader 2.1x less |
| Peak resident, MiB | 178.5 (178.4 to 178.8) | 148.6 (148.5 to 148.9) | J2ME Loader 1.2x less |
| PSS with J2ME Loader's main process, MiB | 76.0 | 54.1 | J2ME Loader 1.4x less |

### The real games on Android

Shown is the frames on screen a second, as Android counts them for the
app. Drawn is the frames the game drew a second, from FastEmu's bench
log; J2ME Loader has no such count. PSS is the memory of the game's
process. Only the first frame and CPU a second show their ranges;
`android.md` has the rest.

| Game | App | First frame, ms | Drawn | Shown | CPU ms/s | PSS, MiB |
| --- | --- | --- | --- | --- | --- | --- |
| Block Fall | FastEmu | 1048 (962 to 1112) | 19.6 | 19.5 | 110.7 (108.0 to 120.4) | 94.7 |
| Block Fall | J2ME Loader | 1058 (786 to 1161) | n/a | 19.5 | 39.2 (37.0 to 41.6) | 36.7 |
| BombMan | FastEmu | 1039 (759 to 1125) | 29.2 | 29.1 | 204.7 (188.1 to 240.6) | 97.4 |
| BombMan | J2ME Loader | 924 (749 to 972) | n/a | 36.9 | 88.0 (77.7 to 115.5) | 40.9 |
| Shooter | FastEmu | 1007 (836 to 1249) | 0.0 | none | 0.3 (0.3 to 0.3) | 92.9 |
| Shooter | J2ME Loader | could not install it | | | | |
| Skocko | FastEmu | 1070 (845 to 1092) | 1.0 | 0.9 | 6.3 (6.3 to 6.7) | 74.9 |
| Skocko | J2ME Loader | 1003 (832 to 1172) | n/a | 0.9 | 2.3 (2.3 to 2.3) | 34.6 |
| Star Defender | FastEmu | 1007 (759 to 1035) | 19.6 | 19.5 | 114.5 (113.3 to 117.4) | 95.4 |
| Star Defender | J2ME Loader | 1100 (734 to 1218) | n/a | 19.5 | 45.0 (42.0 to 52.3) | 38.6 |
| Stick Fight | FastEmu | 1108 (827 to 1230) | 29.3 | 29.3 | 200.0 (196.3 to 213.1) | 108.0 |
| Stick Fight | J2ME Loader | 1064 (1011 to 2308) | n/a | 29.3 | 80.2 (71.7 to 87.0) | 41.2 |
| Tower Guard | FastEmu | 1030 (938 to 1098) | 19.6 | 19.5 | 117.7 (115.9 to 121.3) | 95.7 |
| Tower Guard | J2ME Loader | 1033 (902 to 1174) | n/a | 19.5 | 41.2 (40.3 to 49.3) | 36.9 |
| Traffic Dash | FastEmu | 997 (873 to 1080) | 19.5 | 19.5 | 122.3 (112.6 to 277.3) | 95.8 |
| Traffic Dash | J2ME Loader | 1023 (795 to 1193) | n/a | 19.5 | 45.3 (41.3 to 46.6) | 37.4 |

- **Shooter**, whose suite is named MobileGame: J2ME Loader could not
  install it. Its converter stopped with `Uncaught translation error:
  aa2: stack: overflow`. FastEmu ran it, and the bench's keys took it to
  its About screen, where it drew no new frames, and FastEmu took 0.3 ms
  a second there, with its window and its sound output at rest.
- **Skocko** draws a new frame once a second, and FastEmu's window shows
  just those.
- **BombMan** drew 29.2 frames a second in FastEmu, under its frame cap,
  as on Windows. J2ME Loader has no cap and showed 36.9. So J2ME Loader
  did more work in it, and still took 2.3 times less processor time.

### Kernels on Android

Time of one repetition, ms. Warm is the median of rounds 2 to 5; cold is
the first repetition. `+/-1` marks a time under 20 steps of the clock.

| Kernel | FastEmu warm | J2ME Loader warm | Warm ratio | Cold ratio |
| --- | --- | --- | --- | --- |
| cpu.int | 15.37 (+/-1) | 14.39 (+/-1) | J2ME Loader 1.1x faster | FastEmu 7.4x faster |
| cpu.call | 65.19 | 1.27 (+/-1) | J2ME Loader 51.4x faster | J2ME Loader 16.0x faster |
| cpu.sieve | 12.64 (+/-1) | 10.37 (+/-1) | J2ME Loader 1.2x faster | about the same |
| cpu.sort | 21.24 | 5.01 (+/-1) | J2ME Loader 4.2x faster | J2ME Loader 2.3x faster |
| cpu.actors | 72.54 | 2.85 (+/-1) | J2ME Loader 25.5x faster | J2ME Loader 6.8x faster |
| cpu.long | 7.48 (+/-1) | 5.55 (+/-1) | J2ME Loader 1.3x faster | about the same |
| cpu.float | 14.43 (+/-1) | 23.14 | FastEmu 1.6x faster | FastEmu 1.5x faster |
| cpu.string | 105.35 | 31.27 | J2ME Loader 3.4x faster | J2ME Loader 3.2x faster |
| cpu.collections | 116.00 | 31.19 | J2ME Loader 3.7x faster | J2ME Loader 3.6x faster |
| mem.small | 147.88 | 10.53 (+/-1) | J2ME Loader 14.0x faster | J2ME Loader 7.4x faster |
| mem.arrays | 154.42 | 99.35 | J2ME Loader 1.6x faster | J2ME Loader 1.5x faster |
| mem.gc | 4.39 (+/-1) | 12.41 (+/-1) | FastEmu 2.8x faster | FastEmu 3.8x faster |
| draw.fillrect | 85.00 | 169.40 | FastEmu 2.0x faster | FastEmu 1.9x faster |
| draw.line | 176.25 | 280.75 | FastEmu 1.6x faster | FastEmu 1.7x faster |
| draw.image | 87.54 | 332.62 | FastEmu 3.8x faster | FastEmu 3.0x faster |
| draw.alpha | 300.12 | 163.21 | J2ME Loader 1.8x faster | J2ME Loader 1.8x faster |
| draw.region | 386.62 | 678.25 | FastEmu 1.8x faster | FastEmu 1.7x faster |
| draw.text | 164.12 | 376.62 | not compared | not compared |
| draw.rgb | 218.50 | 1889.00 | FastEmu 8.6x faster | FastEmu 8.0x faster |
| draw.scene | 0.09 (+/-1) | 0.13 (+/-1) | FastEmu 1.5x faster | n/a |

Every CPU and memory kernel printed the same check value in both apps.
Text is not compared: J2ME Loader draws its medium font at 22 pixels,
FastEmu at 14.

The whole kernel run took FastEmu 56885 ms of processor time in 58808
of wall time, 0.97 cores in use, and J2ME Loader 72595 in 65675, 1.11.

### Every game at once on Android

J2ME Loader runs one game at a time, so only FastEmu ran this.

| Measure | FastEmu |
| --- | --- |
| Last first frame, ms | 1282 (978 to 1463) |
| CPU ms a second | 742.4 (708.4 to 756.7) |
| PSS, MiB | 150.9 (150.5 to 152.2) |
| Presents a second | 51.1 (50.5 to 56.6) |

All eight together took about six and a half times what one game that
draws 20 frames a second takes alone. The window draws every game's tile
whenever one of them has a new frame, 51 times a second here. That is
about what the run before #125 measured, 695 ms a second, from 572 to
784.

### What the Android bench flagged

- The first kernel run of each app began while the emulator was still
  busy after the install: after a minute's wait, it was at 1716 busy ms
  a second before FastEmu's and 1474 before J2ME Loader's. The medians
  sit with the other three runs.
- In 11 of the 80 measurements, the rest of the emulator took over 500
  busy ms a second while the samples ran, at most 1155: seven of
  FastEmu's, among them the scene's first run and Traffic Dash's second,
  which holds that row's highest processor time, 277.3, and four of J2ME
  Loader's. No median depends on them.
- The scene's first paint and the games' first frames came later in both
  apps than in the run of 2026-11-28, by a quarter to a third: the
  emulator's own speed, as above.

## Where J2ME Loader is faster

J2ME Loader turns a game's classes into Android's own format when it
installs the game. Android's runtime then runs them, and compiles the
busy parts to machine code as they run, with inlining and fast
allocation. FastEmu runs a game in a virtual machine of its own: it
interprets each method first and compiles it with Cranelift once it is
hot, and every call, allocation and library method goes through the
virtual machine's own Rust code.

So FastEmu now runs arithmetic about as fast as J2ME Loader, and
floating point 1.6 times faster. J2ME Loader was 1.2 to 1.3 times faster
at arrays and `long` arithmetic, and far faster where code calls methods
and makes objects: 51.4 times in calls, 25.5 times in the actors kernel,
4.2 times in sorting, 3.4 and 3.7 times in strings and collections, and
14.0 and 1.6 times in making small objects and arrays. FastEmu was
faster at a full collection, 4.39 ms against 12.41. The next steps are
issues of FastEmu's
[v0.3.0](https://github.com/fzn0x/FastEmu/milestone/4).

In drawing, J2ME Loader was faster at alpha images, 1.8 times. FastEmu
was faster at the other six kernels compared.

In the games, the larger cost is still FastEmu's window, not game code.
In a profile of Block Fall after #125, the window's thread took 60
percent of the app, and nearly half of that went to Vulkan calls, which
on the emulator pass through a pipe to the computer and back. Copying
each frame into the graphics card's memory and laying out the window
took most of the rest. A sleeping game thread is still woken by every
change in the virtual machine, and on the emulator each wake reads the
clock.

J2ME Loader also took less memory. Its game process holds the game and
its drawing, and its list of games is in a second process. FastEmu's one
process holds the whole app beside the game: its interface, its library
and its graphics. Counting both of J2ME Loader's processes, it still took
1.5 to 1.9 times less.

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
  lists them with their licenses.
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
