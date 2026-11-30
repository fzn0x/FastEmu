- Games that build text or keep lists and tables run faster.
  `StringBuffer` adds numbers and text without copying them first, and
  `Vector` and `Hashtable` no longer look their own parts up by name on
  every call, nor take a lock no other thread holds or waits for. The
  bench's string test runs in 70 to 72 percent of the time it took, and
  its collection test in 54 to 55 percent, with compiling on or off
  (#129).
