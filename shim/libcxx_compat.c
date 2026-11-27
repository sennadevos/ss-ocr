/*
 * One function from recent LLVM libc++, for systems whose libc++ is older.
 *
 * libcactus.a is compiled against a libc++ where the byte hash behind std::hash<std::string>
 * lives in the library, as std::__1::__hash_memory(const void*, size_t). Older libc++ (19 on
 * Debian 13 was checked) does not export it, and linking then fails with that one undefined
 * symbol. This file supplies it.
 *
 * The symbol is weak, so a libc++ that has the real one wins without a duplicate-symbol
 * error. Any deterministic hash is correct here: every caller in the process reaches this one
 * function and the values never leave the process.
 */
#include <stddef.h>
#include <stdint.h>

size_t cactus_hash_memory(const void *data, size_t size) __asm__("_ZNSt3__113__hash_memoryEPKvm");

__attribute__((weak, visibility("default")))
size_t cactus_hash_memory(const void *data, size_t size) {
    const unsigned char *bytes = data;
    uint64_t hash = UINT64_C(0xcbf29ce484222325); /* FNV-1a */
    for (size_t i = 0; i < size; i++) {
        hash = (hash ^ bytes[i]) * UINT64_C(0x100000001b3);
    }
    hash ^= hash >> 33; /* finalizer, so short keys still spread over the high bits */
    hash *= UINT64_C(0xff51afd7ed558ccd);
    hash ^= hash >> 33;
    return (size_t)hash;
}
