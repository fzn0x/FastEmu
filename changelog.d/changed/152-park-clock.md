- On Android and Linux, a game thread that sleeps reads the clock once a
  sleep, not three times: the wait now hands the system the time to wake
  it, instead of asking the time before and after. On the Android
  emulator each read is a call into the kernel, about 7 microseconds;
  the processor time this saves there is within the noise of a run, and
  games draw the same frames (#152).
