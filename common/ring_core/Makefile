# Host-side tests for the portable ring core (no ESP-IDF needed).
CC ?= cc
CFLAGS = -std=c11 -Wall -Wextra -Werror -pedantic -g -fsanitize=address,undefined -Iinclude -Itest
SRC = rc_proto.c rc_gesture.c rc_app.c

test/ring_vectors_gen.h: ../../protocol/ring_vectors.json ../../tools/gen_c_ring_vectors.py
	python3 ../../tools/gen_c_ring_vectors.py $@

build-host/test_ring_core: test/test_ring_core.c test/ring_vectors_gen.h $(SRC) include/rc_proto.h include/rc_gesture.h include/rc_app.h
	mkdir -p build-host
	$(CC) $(CFLAGS) test/test_ring_core.c $(SRC) -o $@

test: build-host/test_ring_core
	./build-host/test_ring_core

clean:
	rm -rf build-host test/ring_vectors_gen.h
.PHONY: test clean
