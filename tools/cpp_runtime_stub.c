#include <stdlib.h>
#include <stddef.h>
char* __std_system_error_allocate_message(size_t size) { return (char*)malloc(size ? size : 1); }
void  __std_system_error_deallocate_message(char* p) { free(p); }
size_t __std_count_trivial_1(const void* f, const void* l) { (void)f;(void)l; return 0; }
size_t __std_count_trivial_4(const void* f, const void* l) { (void)f;(void)l; return 0; }
size_t __std_count_trivial_8(const void* f, const void* l) { (void)f;(void)l; return 0; }
ptrdiff_t __std_find_end_1(const void* f1, const void* l1, const void* f2, const void* l2) { (void)f1;(void)l1;(void)f2;(void)l2; return 0; }
const void* __std_find_first_of_trivial_pos_1(const void* f, size_t n, const void* s, size_t m) { (void)f;(void)n;(void)s;(void)m; return f; }
ptrdiff_t __std_find_last_trivial_1(const void* f, size_t n, int v) { (void)f;(void)n;(void)v; return 0; }
ptrdiff_t __std_find_trivial_1(const void* f, size_t n, int v) { (void)f;(void)n;(void)v; return (ptrdiff_t)n; }
ptrdiff_t __std_find_trivial_2(const void* f, size_t n, int v) { (void)f;(void)n;(void)v; return (ptrdiff_t)n; }
ptrdiff_t __std_find_trivial_4(const void* f, size_t n, int v) { (void)f;(void)n;(void)v; return (ptrdiff_t)n; }
ptrdiff_t __std_find_trivial_8(const void* f, size_t n, int v) { (void)f;(void)n;(void)v; return (ptrdiff_t)n; }
void __std_init_once_begin_initialize_clr(void* p, unsigned long* f, void** c) { (void)p;(void)f;(void)c; if (f) *f = 1; }
void __std_init_once_complete_clr(void* p, unsigned long f, void* c) { (void)p;(void)f;(void)c; }
void __std_init_once_link_alternate_names_and_abort(void) { }
ptrdiff_t __std_max_element_1(const void* f, const void* l) { (void)f;(void)l; return 0; }
ptrdiff_t __std_max_element_4(const void* f, const void* l) { (void)f;(void)l; return 0; }
ptrdiff_t __std_max_element_8(const void* f, const void* l) { (void)f;(void)l; return 0; }
unsigned __std_min_4u(unsigned a, unsigned b) { return a < b ? a : b; }
ptrdiff_t __std_min_element_f(const void* f, const void* l) { (void)f;(void)l; return 0; }
ptrdiff_t __std_minmax_element_8(const void* f, const void* l) { (void)f;(void)l; return 0; }
ptrdiff_t __std_mismatch_1(const void* f1, size_t n1, const void* f2) { (void)f1;(void)n1;(void)f2; return (ptrdiff_t)n1; }
ptrdiff_t __std_mismatch_4(const void* f1, size_t n1, const void* f2) { (void)f1;(void)n1;(void)f2; return (ptrdiff_t)n1; }
ptrdiff_t __std_mismatch_8(const void* f1, size_t n1, const void* f2) { (void)f1;(void)n1;(void)f2; return (ptrdiff_t)n1; }
ptrdiff_t __std_remove_1(const void* f, size_t n, int v) { (void)f;(void)n;(void)v; return (ptrdiff_t)n; }
ptrdiff_t __std_remove_8(const void* f, size_t n, int v) { (void)f;(void)n;(void)v; return (ptrdiff_t)n; }
ptrdiff_t __std_replace_4(const void* f, size_t n, int o, int v) { (void)f;(void)n;(void)o;(void)v; return 0; }
ptrdiff_t __std_replace_8(const void* f, size_t n, long long o, long long v) { (void)f;(void)n;(void)o;(void)v; return 0; }
ptrdiff_t __std_reverse_copy_trivially_copyable_1(const void* f, size_t n, void* d) { (void)f;(void)n;(void)d; return (ptrdiff_t)n; }
ptrdiff_t __std_search_1(const void* f1, size_t n1, const void* f2, size_t n2) { (void)f1;(void)n1;(void)f2;(void)n2; return (ptrdiff_t)n1; }
void __std_swap_ranges_trivially_swappable_noalias(const void* f, size_t n, void* d) { (void)f;(void)n;(void)d; }
void _Thrd_sleep_for(long long ns) { (void)ns; }