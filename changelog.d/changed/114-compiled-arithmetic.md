- FastEmu compiles the parts of a game's code that run most and only
  compute, such as its math loops, to machine code. The bench's integer,
  long and float tests run 18, 23 and 19 times faster. Code that works
  on objects, arrays and calls runs as before (#114).
