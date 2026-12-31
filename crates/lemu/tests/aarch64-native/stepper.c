/*
 * Executes programs one instruction at a time on the processor of an arm64 Linux,
 * for ../aarch64_native.rs.
 *
 * A command is a line, and so is its answer. Numbers are hexadecimal.
 *
 *   start (ADDR RIGHTS BYTES)...   ends the program before and makes a new one that
 *                                  has this memory; answers with its process
 *   set X0..X30 SP PC NZCV         answers with "ok", as the next one does
 *   set-vectors (LOW HIGH)*32 FPSR FPCR
 *   vectors                        answers with the numbers of "set-vectors"
 *   step                           answers with the numbers of "set", and after them
 *                                  with the number, code and address of a signal if
 *                                  the instruction caused one
 *   read ADDR LEN                  answers with bytes
 *
 * RIGHTS has letters of "rwx". A program gets no signal: one that an instruction
 * causes only ends its step. Memory is complete before the first step, so no cache
 * can have old instructions.
 */
#define _GNU_SOURCE
#include <elf.h>
#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/ptrace.h>
#include <sys/resource.h>
#include <sys/uio.h>
#include <sys/user.h>
#include <sys/wait.h>
#include <unistd.h>

#define PAGE 4096
#define FLAGS 0xf0000000u

static pid_t child;

/* Without the buffers of stdio, which a child shares with its parent. */
static _Noreturn void refuse(const char *what, const char *why)
{
    fprintf(stderr, "stepper: %s: %s\n", what, why);
    _exit(1);
}

static _Noreturn void fail(const char *what)
{
    refuse(what, strerror(errno));
}

static char *word(void)
{
    char *found = strtok(NULL, " \n");
    if (!found)
        refuse("command", "something is missing");
    return found;
}

static uint64_t number(void)
{
    char *end, *text = word();
    uint64_t value = strtoull(text, &end, 16);
    if (*end)
        refuse("not a number", text);
    return value;
}

/* Waits until the child stops, and returns the signal that stopped it. */
static int wait_for_stop(void)
{
    int status;
    if (waitpid(child, &status, 0) < 0)
        fail("waitpid");
    if (!WIFSTOPPED(status))
        refuse("child", "it has ended");
    return WSTOPSIG(status);
}

static void registers(int request, const char *name, int kind, void *data, size_t size)
{
    struct iovec all = { data, size };
    if (ptrace(request, child, (void *)(intptr_t)kind, &all) < 0)
        fail(name);
}

static void get(int kind, void *data, size_t size)
{
    registers(PTRACE_GETREGSET, "PTRACE_GETREGSET", kind, data, size);
}

static void set(int kind, void *data, size_t size)
{
    registers(PTRACE_SETREGSET, "PTRACE_SETREGSET", kind, data, size);
}

/* In the child: memory with the bytes that a word of the command has. */
static void map(uint64_t addr, const char *rights, const char *bytes)
{
    size_t len = strlen(bytes) / 2;
    int protection = (strchr(rights, 'r') ? PROT_READ : 0)
                   | (strchr(rights, 'w') ? PROT_WRITE : 0)
                   | (strchr(rights, 'x') ? PROT_EXEC : 0);
    unsigned char *place = mmap((void *)addr, len, PROT_READ | PROT_WRITE,
                                MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
    if (place == MAP_FAILED)
        fail("mmap");
    /* What Linux before 4.17 does. */
    if (place != (void *)addr)
        refuse("mmap", "the place is not free");
    for (size_t i = 0; i < len; i++)
        if (sscanf(bytes + 2 * i, "%2hhx", &place[i]) != 1)
            refuse("start", "not a byte");
    __builtin___clear_cache((char *)place, (char *)place + len);
    if (mprotect(place, len, protection) < 0)
        fail("mprotect");
}

static void start(void)
{
    if (child) {
        if (kill(child, SIGKILL) < 0)
            fail("kill");
        if (waitpid(child, NULL, 0) < 0)
            fail("waitpid");
    }
    child = fork();
    if (child < 0)
        fail("fork");
    if (child == 0) {
        /* The stack must not grow when a program uses an address below it. */
        struct rlimit none = { 0, 0 };
        if (ptrace(PTRACE_TRACEME, 0, NULL, NULL) < 0)
            fail("PTRACE_TRACEME");
        for (char *addr; (addr = strtok(NULL, " \n"));) {
            char *rights = word();
            map(strtoull(addr, NULL, 16), rights, word());
        }
        if (setrlimit(RLIMIT_STACK, &none) < 0)
            fail("setrlimit");
        raise(SIGSTOP);
        refuse("child", "it goes on by itself");
    }
    wait_for_stop();
    if (ptrace(PTRACE_SETOPTIONS, child, NULL, (void *)PTRACE_O_EXITKILL) < 0)
        fail("PTRACE_SETOPTIONS");
    printf("%x\n", child);
}

static void set_general(void)
{
    struct user_regs_struct all;
    get(NT_PRSTATUS, &all, sizeof all);
    for (int i = 0; i < 31; i++)
        all.regs[i] = number();
    all.sp = number();
    all.pc = number();
    all.pstate = (all.pstate & ~(uint64_t)FLAGS) | (number() & FLAGS);
    set(NT_PRSTATUS, &all, sizeof all);
    puts("ok");
}

static void set_vectors(void)
{
    struct user_fpsimd_struct all = { 0 };
    for (int i = 0; i < 32; i++) {
        uint64_t low = number();
        all.vregs[i] = (__uint128_t)number() << 64 | low;
    }
    all.fpsr = number();
    all.fpcr = number();
    set(NT_PRFPREG, &all, sizeof all);
    puts("ok");
}

static void show_vectors(void)
{
    struct user_fpsimd_struct all;
    get(NT_PRFPREG, &all, sizeof all);
    for (int i = 0; i < 32; i++)
        printf("%lx %lx ", (uint64_t)all.vregs[i], (uint64_t)(all.vregs[i] >> 64));
    printf("%x %x\n", all.fpsr, all.fpcr);
}

static void step(void)
{
    struct user_regs_struct all;
    siginfo_t info;
    if (ptrace(PTRACE_SINGLESTEP, child, NULL, NULL) < 0)
        fail("PTRACE_SINGLESTEP");
    int stopped = wait_for_stop();
    if (ptrace(PTRACE_GETSIGINFO, child, NULL, &info) < 0)
        fail("PTRACE_GETSIGINFO");
    get(NT_PRSTATUS, &all, sizeof all);
    for (int i = 0; i < 31; i++)
        printf("%llx ", (unsigned long long)all.regs[i]);
    printf("%llx %llx %llx", (unsigned long long)all.sp, (unsigned long long)all.pc,
           (unsigned long long)all.pstate & FLAGS);
    if (stopped != SIGTRAP || info.si_code != TRAP_TRACE)
        printf(" %x %x %lx", stopped, info.si_code, (uint64_t)info.si_addr);
    puts("");
}

static void show_memory(void)
{
    static unsigned char bytes[4 * PAGE];
    uint64_t addr = number(), len = number();
    if (len > sizeof bytes)
        refuse("read", "too much at once");
    struct iovec here = { bytes, len }, there = { (void *)addr, len };
    ssize_t count = process_vm_readv(child, &here, 1, &there, 1, 0);
    if (count < 0)
        fail("process_vm_readv");
    if ((uint64_t)count != len)
        refuse("process_vm_readv", "not all of it is there");
    for (uint64_t i = 0; i < len; i++)
        printf("%02x", bytes[i]);
    puts("");
}

int main(void)
{
    static const struct {
        const char *name;
        void (*run)(void);
    } commands[] = {
        { "start", start },
        { "set", set_general },
        { "set-vectors", set_vectors },
        { "vectors", show_vectors },
        { "step", step },
        { "read", show_memory },
    };
    const size_t count = sizeof commands / sizeof *commands;
    char *line = NULL;
    size_t size = 0;

    if (sysconf(_SC_PAGESIZE) != PAGE)
        refuse("sysconf", "a page is not 4 KiB");
    while (getline(&line, &size, stdin) > 0) {
        const char *name = strtok(line, " \n");
        size_t i = 0;
        while (i < count && name && strcmp(name, commands[i].name))
            i++;
        if (!name || i == count)
            refuse("no such command", name ? name : "");
        if (!child && commands[i].run != start)
            refuse(name, "nothing has been started");
        commands[i].run();
        if (fflush(stdout))
            fail("fflush");
    }
    return 0;
}
