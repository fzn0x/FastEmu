- Compiled code now also reads and writes fields and arrays, calls
  methods, makes objects, casts, throws and takes locks, so whole game
  loops run as machine code. The bench's sieve and sort tests run 9.7
  and 6.4 times faster, its object test 2.2 times, its recursive calls
  1.5 times, and its string, collection and allocation tests 6 to 12
  percent faster. A method compiles after 10000 calls, not 1000, and
  one of more than 500 instructions, such as a game's main loop and its
  drawing, stays interpreted, so compiling no longer costs a game more
  than it gains: compiling Stick Fight's main loop held the game up for
  145 ms. Each object a game makes takes 16 more bytes of memory while
  compiling is on (#115).
