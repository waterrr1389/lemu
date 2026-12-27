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

#define EACH(use) \
	use(0) use(1) use(2) use(3) use(4) use(5) use(6) use(7) \
	use(8) use(9) use(10) use(11) use(12) use(13) use(14) use(15) \
	use(16) use(17) use(18) use(19) use(20) use(21) use(22) use(23) \
	use(24) use(25) use(26) use(27) use(28) use(29) use(30) use(31)

/*
 * Loads all 32 registers, adds the last one STEPS times to the others in a
 * rounding mode, and stores them. Meanwhile the numbers are in no other place.
 * Gives the state register at the end.
 */
static unsigned long count(double numbers[32], long steps, unsigned long mode)
{
	unsigned long state;

#define LOAD(r) "fld f" #r ", 8*" #r "(%[numbers])\n"
#define STORE(r) "fsd f" #r ", 8*" #r "(%[numbers])\n"
#define ADD(r) ".if " #r " < 31\n fadd.d f" #r ", f" #r ", f31\n .endif\n"
	asm volatile("fscsr %[mode]\n" EACH(LOAD)
		     "1:\n" EACH(ADD)
		     "addi %[steps], %[steps], -1\n"
		     "bnez %[steps], 1b\n" EACH(STORE)
		     "frcsr %[state]\n"
		     : [steps] "+r"(steps), [state] "=&r"(state)
		     : [numbers] "r"(numbers), [mode] "r"(mode << 5)
		     : "memory", "ft0", "ft1", "ft2", "ft3", "ft4", "ft5", "ft6", "ft7",
		       "fs0", "fs1", "fa0", "fa1", "fa2", "fa3", "fa4", "fa5", "fa6",
		       "fa7", "fs2", "fs3", "fs4", "fs5", "fs6", "fs7", "fs8", "fs9",
		       "fs10", "fs11", "ft8", "ft9", "ft10", "ft11");
	return state;
}

/*
 * Whether one long count, during which other processes run, equals the same in
 * short pieces. Every process has other numbers and one of four modes, in which
 * the sums differ.
 */
static int computes(int process)
{
	enum { PIECES = 1000, STEPS = 100 };
	double whole[32], pieces[32];
	unsigned long mode = process % 4, expected = mode << 5 | 1;

	for (int i = 0; i < 31; i++)
		whole[i] = pieces[i] = process * 1000 + i;
	whole[31] = pieces[31] = 1.0 / 3;
	if (count(whole, (long)PIECES * STEPS, mode) != expected)
		return 0;
	for (int i = 0; i < PIECES; i++)
		if (count(pieces, STEPS, mode) != expected)
			return 0;
	return !memcmp(whole, pieces, sizeof(whole));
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
	printf("\ncommands: ls DIR, cat FILE, fork N, compute N, poweroff\n");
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
		} else if (!strncmp(line, "compute ", 8)) {
			int right = 0, count = atoi(line + 8);

			for (int i = 0; i < count; i++)
				if (!fork())
					exit(computes(i));
			for (int i = 0; i < count; i++) {
				siginfo_t ended = {0};

				syscall(__NR_waitid, P_ALL, 0, &ended, WEXITED, 0);
				right += ended.si_code == CLD_EXITED && ended.si_status == 1;
			}
			printf("%d of %d processes computed right\n", right, count);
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
