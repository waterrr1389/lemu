/* The program that runs at EL0 has other addresses there. */
INCLUDE link.ld
SECTIONS {
  user_image = ALIGN(4096);
  .user 0x400000 : AT(user_image) { *(.user.start) *(.user) }
}
