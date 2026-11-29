- The benchmark page gives FastEmu 0.2.0's numbers. On Windows, with the
  methods a game runs most compiled to machine code, the CPU kernels run
  up to 21 times faster than in FastEmu's interpreter and floating point
  2.5 times faster than on MicroEmulator, and real games still take 1.2
  to 6.5 times less processor time than on MicroEmulator. On Android,
  FastEmu runs floating point 1.6 times faster than J2ME Loader and
  integer arithmetic about as fast, and its app takes 2.3 to 2.9 times
  J2ME Loader's processor time in games, down from 2.8 to 3.4.
  `cargo xtask bench --interpreted` also runs the kernels with compiling
  off and compares the two (#78).
