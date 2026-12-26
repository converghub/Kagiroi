// SPDX-License-Identifier: Apache-2.0
#include <stdlib.h>
#include <stdio.h>
#include <unistd.h>

int main(int argc, char **argv) {
  char **args = calloc((size_t)argc + 3, sizeof(*args));
  if (!args)
    return 1;
  args[0] = "winrun";
  args[1] = "--installed";
  args[2] = "jwcad";
  for (int i = 1; i < argc; ++i)
    args[i + 2] = argv[i];
  execv("/usr/bin/winrun", args);
  perror("winrun");
  return 1;
}
