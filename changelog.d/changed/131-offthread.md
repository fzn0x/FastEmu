- Compiling a game's methods no longer holds the game up. The game's
  thread only checks a method and prepares it, about a tenth of the
  work, and the machine code is made on a thread of its own while the
  game goes on. In Stick Fight's first 45 seconds the game's thread
  waited 28 ms in all for its compiles instead of 361, and never more
  than 4 ms at a time instead of 33, a whole frame. The game takes as
  much processor time and memory as before (#131).
