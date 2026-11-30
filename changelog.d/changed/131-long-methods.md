- FastEmu now compiles a game's methods of up to 2000 instructions, such
  as its drawing, which stayed interpreted past 500. Those over 500
  compile with Cranelift's quicker register allocator, more than twice
  as fast as the rest, so they hold the game up half as long. Stick
  Fight takes a little more processor time in its first 40 seconds,
  while it compiles them, and less after: 27 ms a second against 38
  with 0.2.0, for 3 MiB more memory at its peak. Its main loop, of more
  than 3000 instructions, stays interpreted, since compiling it took 4
  MiB more again. `cargo xtask bench --interpreted` also runs each game
  with compiling off, to compare the two (#131).
