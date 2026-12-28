# Firmware and kernel in one file, as the fw_payload of OpenSBI has them, but
# with a firmware that is there already.
	.section .firmware, "ax"
	.incbin "firmware.bin"

	.section .kernel, "ax"
	.incbin "Image"

	.section .start, "ax"
	.globl _start
_start:
	# The machine has put the hart into a0 and the devicetree into a1.
	la	a2, info
	li	t0, 0x80000000
	jr	t0

	.balign	8
info:	# struct fw_dynamic_info of OpenSBI: magic number, version, the kernel's
	# address and level, options, hart
#if __riscv_xlen == 32
	.word	0x4942534f, 2, 0x80400000, 1, 0, 0
#else
	.dword	0x4942534f, 2, 0x80400000, 1, 0, 0
#endif
