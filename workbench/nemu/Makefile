# Stands in for the directory of NEMU: AM's Makefiles call `run` here with the
# image and NEMU's options. Nothing is built and nothing is committed.
#   make ARCH=riscv32-nemu run NEMU_HOME=<this directory>

RVBRANCH ?= rvbranch
# Further options, such as --screen.
RVFLAGS ?=

run:
	@$(RVBRANCH) nemu $(ARGS) $(RVFLAGS) $(IMG)

.PHONY: run
