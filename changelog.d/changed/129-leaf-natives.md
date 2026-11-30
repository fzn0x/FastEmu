- Compiled game code now works out `Math.max`, `Math.min` and
  `Math.abs` itself, the library calls games make most, instead of
  calling into the virtual machine for each: a call takes under 1 ns
  where it took about 20. Stick Fight makes 63 thousand of them a
  second. The library's other short calls (a `String`'s length and
  characters, `StringBuffer`'s appends, `Vector` and `Hashtable` reads
  and writes, `Integer` values) skip the frame they were given, with
  compiling on or off. The bench's string test takes 6 to 16 percent
  less time and its collection test 13 to 18 percent less (#129).
