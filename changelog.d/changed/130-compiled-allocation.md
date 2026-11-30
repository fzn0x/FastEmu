- Compiled game code now makes objects and arrays itself, without
  handing each one to the interpreter, unless the heap is full and must
  be collected first. The bench's small object test runs 13 percent
  faster and its array test 3 to 8 percent. A game that fills its
  memory gets `OutOfMemoryError` at the same point as before (#130).
