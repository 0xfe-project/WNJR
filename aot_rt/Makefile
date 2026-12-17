CFLAGS ?= -Os
NM ?= nm
OUT := target
LIB := $(OUT)/libaot_rt.a

.PHONY: all check clean
all: $(LIB)

$(OUT)/%.o: %.c aot_rt.h
	@mkdir -p $(OUT)
	$(CC) $(CPPFLAGS) $(CFLAGS) -std=c11 -c $< -o $@

$(LIB): $(OUT)/start.o $(OUT)/trap.o
	$(RM) $@
	$(AR) rcs $@ $^

check: $(OUT)/smoke.o $(LIB)
	$(NM) -P $(LIB) > $(OUT)/symbols
	awk 'NF >= 2 {print $$1, $$2}' $(OUT)/symbols | LC_ALL=C sort > $(OUT)/actual
	printf '%s\n' '_Exit U' 'aot_main U' 'aot_trap T' 'main T' > $(OUT)/expected
	diff -u $(OUT)/expected $(OUT)/actual
	$(CC) $(CFLAGS) $(LDFLAGS) $^ -o $(OUT)/smoke
	@rc=0; $(OUT)/smoke ok || rc=$$?; test $$rc -eq 42
	@rc=0; $(OUT)/smoke trap || rc=$$?; test $$rc -eq 125

clean:
	$(RM) $(LIB) $(OUT)/start.o $(OUT)/trap.o $(OUT)/smoke.o $(OUT)/smoke \
		$(OUT)/symbols $(OUT)/expected $(OUT)/actual
