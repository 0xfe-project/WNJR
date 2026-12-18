CC = cc
CFLAGS = -std=c11 -Wall -Wextra -Wno-switch -Wno-missing-field-initializers -Wno-sign-compare -O2

SRCS = main.c target.c tokenize.c preprocess.c unicode.c strings.c hashmap.c type.c parse.c align.c dump.c \
       njvm_mp.c njvm_ir.c codegen.c cache.c \
       embed.c libc_files.c libc_src.c
OBJS = $(SRCS:.c=.o)

wcc: $(OBJS)
	$(CC) -o $@ $^

$(OBJS): chibicc.h njvm.h cache.h embed.h

test: wcc
	cd $(CURDIR) && ./test/test.sh
	cd $(CURDIR) && ./test/dump-test.sh
	cd $(CURDIR) && ./test/target-layout.sh
	cd $(CURDIR) && ./test/linux-headers.sh
	cd $(CURDIR) && ./test/njvm-v2-codegen.sh

clean:
	rm -f $(OBJS) wcc wcc-aot libaot_rt.a

.PHONY: test clean

.PHONY: native check-native
native: wcc
	$(MAKE) -C ../aot_rt
	cargo build --manifest-path ../Cargo.toml -p wcc-aot --target-dir ../target
	cp ../target/debug/wcc-aot wcc-aot
	cp ../aot_rt/target/libaot_rt.a .

check-native: native
	bash test/native.sh
