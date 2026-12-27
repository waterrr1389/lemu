# Stands in for the directory of NPC: AM's Makefiles call `run` here with the
# image and the options of the simulator. No model is built.
#   make ARCH=riscv32e-npc run NPC_HOME=<this directory>

RVBRANCH ?= rvbranch
# Further options, such as --limit 1G.
RVFLAGS ?=

run:
	@$(RVBRANCH) nemu --machine npc $(ARGS) $(RVFLAGS) $(IMG)

.PHONY: run
