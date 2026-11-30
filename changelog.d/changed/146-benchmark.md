- The benchmark page gives FastEmu 0.3.0's numbers. On Windows, the
  bench's call test takes 18.1 ms where it took 60.5, and MicroEmulator's
  lead in it fell from 26.7 times to 8.0; in its object test it fell
  from 48.4 times to 11.8. Real games still take 1.2 to 6.0 times less
  processor time on FastEmu than on MicroEmulator, and show a first frame
  3.9 to 7.4 times sooner. The bench now also runs each game with
  compiling off: with it on, a frame took the same processor time in
  most games and 1.1 to 1.2 times more in three, and the game held up to
  8 MiB more memory at its peak. On Android, J2ME Loader's lead in the
  call test fell from 51.4 times to 14.7, and FastEmu's app takes 2.2 to
  2.7 times J2ME Loader's processor time in games, down from 2.3 to 2.9
  (#146).
