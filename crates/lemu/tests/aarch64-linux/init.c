/* The first process: says that it runs, and switches the machine off. */
#include <asm/ioctls.h>
#include <linux/reboot.h>

int main(void)
{
	static const char line[] = "Hello from the RAM disk\n";

	write(1, line, sizeof(line) - 1);
	/* Waits until the terminal has sent it, which switching off does not. */
	ioctl(1, TCSBRK, (void *)1);
	reboot(LINUX_REBOOT_CMD_POWER_OFF);
	return 1;
}
