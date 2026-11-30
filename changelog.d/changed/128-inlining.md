- Compiled game code now runs a game's smallest methods, such as the
  getters, setters and constructors of its objects, inside the code that
  calls them, without a call at all. The bench's small object test runs
  8 percent faster than with direct calls alone; the other tests run as
  before, since their methods are too large to run this way (#128).
