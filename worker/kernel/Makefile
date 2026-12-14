# The one way the host module is built, by the module's build (build.rs) and
# by DKMS on a host alike: the kernel's own build, for the kernel whose build
# directory is KERNELDIR, with the compiler that built that kernel (compiler).
# The paths written into the module are relative to this directory, so that
# where it is built changes no byte. VIRTAX_TEST_HOOKS counts only when given
# on make's command line, never from the environment; version.h, which only a
# package carries, gives the module a release's version.
KERNELDIR ?= /lib/modules/$(shell uname -r)/build
hooks := $(if $(filter command line,$(origin VIRTAX_TEST_HOOKS)),$(VIRTAX_TEST_HOOKS))
version := $(if $(wildcard $(CURDIR)/version.h),"CFLAGS_c/main.o=-include $(CURDIR)/version.h")

modules:
	words=$$(sh ./compiler '$(KERNELDIR)') && \
	$(MAKE) -C '$(KERNELDIR)' M='$(CURDIR)' $$words VIRTAX_TEST_HOOKS='$(hooks)' \
		KCFLAGS='-ffile-prefix-map=$(CURDIR)=.' $(version) modules

.PHONY: modules
