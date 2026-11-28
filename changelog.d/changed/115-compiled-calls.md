- Compiled code now also reads and writes fields and arrays, calls
  methods, makes objects, casts, throws and takes locks, so whole game
  loops run as machine code. The bench's sieve and sort tests run 9 and
  6 times faster, its object test 2.4 times and its recursive calls 1.5
  times. Loops that call the Java library on every pass, such as the
  string and collection tests, run 12 to 16 percent slower than
  interpreted. Each object a game makes takes 16 more bytes of memory
  while compiling is on (#115).
