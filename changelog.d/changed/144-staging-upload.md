- On Android and Linux, FastEmu's window sends a game's new frame to the
  graphics card through memory it reuses, instead of making a buffer for
  it in every frame, so a frame makes 10 fewer graphics calls. In Block
  Fall on the Android emulator, making those buffers took a tenth of the
  window's processor time, and the window no longer does it (#144).
