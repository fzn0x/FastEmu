- Compiled game code now calls the methods it has compiled straight away,
  instead of through the virtual machine's own call path, so a game's
  small methods cost less to call. The bench's recursive call test runs
  3.5 times faster than in 0.2.0, its object test 4.2 times, its sort 29
  percent faster and its small object test 18 percent (#128).
