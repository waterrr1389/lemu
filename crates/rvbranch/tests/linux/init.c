/* The first process: a shell that needs nothing but the kernel. */
#include <asm/siginfo.h>
#include <linux/reboot.h>
#include <linux/wait.h>

static void show(const char *path)
{
	char buf[512];
	int fd = open(path, O_RDONLY), n;

	if (fd < 0) {
		printf("%s: error %d\n", path, errno);
		return;
	}
	while ((n = read(fd, buf, sizeof(buf))) > 0)
		write(1, buf, n);
	close(fd);
}

static void list(const char *path)
{
	char buf[1024];
	int fd = open(path, O_RDONLY | O_DIRECTORY), n;

	if (fd < 0) {
		printf("%s: error %d\n", path, errno);
		return;
	}
	while ((n = getdents64(fd, (void *)buf, sizeof(buf))) > 0)
		for (int at = 0; at < n;) {
			struct linux_dirent64 *d = (void *)(buf + at);

			printf("%s  ", d->d_name);
			at += d->d_reclen;
		}
	printf("\n");
	close(fd);
}

int main(void)
{
	char line[128];

	mkdir("/dev", 0755);
	mkdir("/proc", 0755);
	mkdir("/sys", 0755);
	mount("dev", "/dev", "devtmpfs", 0, 0);
	mount("proc", "/proc", "proc", 0, 0);
	mount("sys", "/sys", "sysfs", 0, 0);
	if (setsid() >= 0) {
		int tty = open("/dev/console", O_RDWR);

		for (int i = 0; i < 3 && tty >= 0; i++)
			dup2(tty, i);
	}
	printf("\ncommands: ls DIR, cat FILE, fork N, poweroff\n");
	for (;;) {
		int n;

		write(1, "$ ", 2);
		n = read(0, line, sizeof(line) - 1);
		if (n <= 0)
			break;
		line[n] = 0;
		if (line[n - 1] == '\n')
			line[n - 1] = 0;
		if (!strncmp(line, "ls", 2)) {
			list(line[2] ? line + 3 : "/");
		} else if (!strncmp(line, "cat ", 4)) {
			show(line + 4);
		} else if (!strncmp(line, "fork ", 5)) {
			int sum = 0, count = atoi(line + 5);

			for (int i = 1; i <= count; i++) {
				siginfo_t ended = {0};
				int pid = fork();

				if (!pid)
					exit(i & 7);
				/* RV32 has no other call of this kind. */
				syscall(__NR_waitid, P_PID, pid, &ended, WEXITED, 0);
				sum += ended.si_status;
			}
			printf("%d children, sum of their exit codes %d\n", count, sum);
		} else if (!strcmp(line, "mount")) {
			mkdir("/disk", 0755);
			printf("mount: %d\n", mount("/dev/vda", "/disk", "ext4", 0, 0) ? errno : 0);
		} else if (!strncmp(line, "write ", 6)) {
			int fd = open("/disk/new", O_WRONLY | O_CREAT | O_APPEND, 0644);

			write(fd, line + 6, strlen(line + 6));
			write(fd, "\n", 1);
			printf("write: %d\n", fsync(fd) ? errno : 0);
			close(fd);
		} else if (!strcmp(line, "poweroff")) {
			syscall(__NR_sync);
			reboot(LINUX_REBOOT_CMD_POWER_OFF);
		} else if (line[0]) {
			printf("unknown: %s\n", line);
		}
	}
	return 0;
}
