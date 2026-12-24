// A stand-in for fseventsd, so a test can end and replace the server of an FSEvents stream without touching the real one.
//
// As a program (cc standin.c): a server that accepts every stream and never sends an event. It registers under the name in
// argv[1], prints "registered" for each stream, and ends when its stdin closes.
// As a library (cc -dynamiclib -DLOOKUP standin.c), loaded with DYLD_INSERT_LIBRARIES: sends the process's lookup of
// com.apple.FSEvents to the name in FSEVENTS_STANDIN, after it refused the first FSEVENTS_REFUSALS of them. dyld ignores such a
// replacement in a main program. Prints "waiting" when a lookup finds no server.

#include <mach/mach.h>
#include <pthread.h>
#include <servers/bootstrap.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#ifdef LOOKUP

extern kern_return_t bootstrap_look_up2(mach_port_t, const char *, mach_port_t *, pid_t, uint64_t);

// launchd holds a lookup until the service is up. A bootstrap_register name has no such hold, so this waits for it.
static kern_return_t look_up(mach_port_t bootstrap, const char *name, mach_port_t *port, pid_t pid, uint64_t flags) {
  const char *standin = getenv("FSEVENTS_STANDIN");
  if (!standin || strcmp(name, "com.apple.FSEvents")) return bootstrap_look_up2(bootstrap, name, port, pid, flags);
  static atomic_int lookups;
  if (atomic_fetch_add(&lookups, 1) < atoi(getenv("FSEVENTS_REFUSALS"))) return BOOTSTRAP_UNKNOWN_SERVICE;
  if (!bootstrap_look_up(bootstrap, standin, port)) return KERN_SUCCESS;
  puts("waiting");
  fflush(stdout);
  while (bootstrap_look_up(bootstrap, standin, port)) usleep(20000);
  return KERN_SUCCESS;
}

__attribute__((used, section("__DATA,__interpose"))) static struct {
  void *with, *replaced;
} lookup = {(void *)look_up, (void *)bootstrap_look_up2};

#else

#pragma clang diagnostic ignored "-Wdeprecated-declarations"

// f2d_register_rpc, as FSEvents sends it on macOS 26: the answer is one port, whose death tells the client that the server is gone.
enum { REGISTER = 66000, REGISTERED = 66100 };

typedef struct {
  mach_msg_header_t header;
  mach_msg_body_t body;
  mach_msg_port_descriptor_t port;
} Registered;

static void *end_with_stdin(void *unused) {
  char byte;
  while (read(0, &byte, 1) > 0) {}
  _exit(0);
}

int main(int argc, char **argv) {
  mach_port_t self = mach_task_self(), service;
  pthread_t thread;
  pthread_create(&thread, NULL, end_with_stdin, NULL);
  mach_port_allocate(self, MACH_PORT_RIGHT_RECEIVE, &service);
  mach_port_insert_right(self, service, service, MACH_MSG_TYPE_MAKE_SEND);
  kern_return_t error = bootstrap_register(bootstrap_port, argv[1], service);
  if (error) {
    fprintf(stderr, "bootstrap_register: %s\n", bootstrap_strerror(error));
    return 1;
  }
  static union {
    mach_msg_header_t header;
    char bytes[1 << 16];
  } request;
  for (;;) {
    if (mach_msg(&request.header, MACH_RCV_MSG, 0, sizeof request, service, 0, 0)) return 1;
    if (request.header.msgh_id != REGISTER) {
      fprintf(stderr, "unknown request %d\n", request.header.msgh_id);
      return 1;
    }
    Registered answer = {0};
    answer.header.msgh_bits = MACH_MSGH_BITS_COMPLEX | MACH_MSGH_BITS(MACH_MSGH_BITS_REMOTE(request.header.msgh_bits), 0);
    answer.header.msgh_size = sizeof answer;
    answer.header.msgh_remote_port = request.header.msgh_remote_port;
    answer.header.msgh_id = REGISTERED;
    answer.body.msgh_descriptor_count = 1;
    mach_port_allocate(self, MACH_PORT_RIGHT_RECEIVE, &answer.port.name);
    answer.port.disposition = MACH_MSG_TYPE_MAKE_SEND;
    answer.port.type = MACH_MSG_PORT_DESCRIPTOR;
    if (mach_msg(&answer.header, MACH_SEND_MSG, sizeof answer, 0, 0, 0, 0)) return 1;
    puts("registered");
    fflush(stdout);
  }
}

#endif
