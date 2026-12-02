- Games that keep a lot in memory, such as online games that keep every
  picture their server sends, no longer stop with "OutOfMemoryError: Java
  heap space" once they pass the phone's heap. The heap starts at the
  phone's size, which is what a game first reads, and doubles as the
  game needs, up to 128 MiB (#166).
