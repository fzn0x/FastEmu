- A game's threads that sleep or wait now wake only when their time is
  up, when another thread notifies or interrupts them, or when the lock
  they wait for comes free, not for every repaint, key press or task of
  another thread. On the Android emulator, Stick Fight's game thread
  went from one or two such wakes a second to none, with the same
  frames on screen (#143).
