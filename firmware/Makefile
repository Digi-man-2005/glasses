# Host-side tests for the portable firmware core (no ESP-IDF needed).
CC ?= cc
CFLAGS = -std=c11 -Wall -Wextra -Werror -pedantic -g -fsanitize=address,undefined -Icomponents/glasses_core/include -I$(RING)/include -Itest
RING = ../common/ring_core
SRC = $(wildcard components/glasses_core/*.c) $(RING)/rc_proto.c $(RING)/rc_gesture.c $(RING)/rc_app.c

test/vectors_gen.h: ../protocol/vectors.json ../tools/gen_c_vectors.py
	python3 ../tools/gen_c_vectors.py $@

build-host/test_core: test/test_core.c test/vectors_gen.h $(SRC)
	mkdir -p build-host
	$(CC) $(CFLAGS) test/test_core.c $(SRC) -o $@

build-host/test_store: test/test_store.c test/flash_sim.h $(SRC)
	mkdir -p build-host
	$(CC) $(CFLAGS) test/test_store.c $(SRC) -o $@

build-host/test_ring: test/test_ring.c test/flash_sim.h test/vectors_gen.h $(SRC)
	mkdir -p build-host
	$(CC) $(CFLAGS) test/test_ring.c $(SRC) -o $@

test: build-host/test_core build-host/test_store build-host/test_ring
	./build-host/test_core
	./build-host/test_store
	./build-host/test_ring
	$(MAKE) -C $(RING) test
	sh test/test_pins.sh

clean:
	rm -rf build-host
.PHONY: test clean
