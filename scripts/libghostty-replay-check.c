#include <assert.h>
#include <stdio.h>
#include <string.h>
#include "../deps/ghostty/replay.h"

static void feed(GhosttyTerminal terminal, const char *text) {
  ghostty_terminal_vt_write(terminal, (const uint8_t *)text, strlen(text));
}

static bool replay_into(void *userdata, const uint8_t *data, size_t length) {
  ghostty_terminal_vt_write(userdata, data, length);
  return true;
}

static void check_text(GhosttyTerminal terminal, const char *expected) {
  GhosttyFormatterTerminalOptions options = GHOSTTY_INIT_SIZED(GhosttyFormatterTerminalOptions);
  options.emit = GHOSTTY_FORMATTER_FORMAT_PLAIN;
  options.trim = true;
  GhosttyFormatter formatter;
  assert(ghostty_formatter_terminal_new(NULL, &formatter, terminal, options) == GHOSTTY_SUCCESS);
  size_t length;
  uint8_t *text;
  assert(ghostty_formatter_format_alloc(formatter, NULL, &text, &length) == GHOSTTY_SUCCESS);
  ghostty_formatter_free(formatter);
  assert(length == strlen(expected));
  assert(length == 0 || memcmp(expected, text, length) == 0);
  ghostty_free(NULL, text, length);
}

static void check_copy(GhosttyTerminal terminal) {
  const char expected[] = "full-screen app";
  GhosttyPoint first = {.tag = GHOSTTY_POINT_TAG_ACTIVE};
  GhosttyPoint last = {.tag = GHOSTTY_POINT_TAG_ACTIVE, .value.coordinate.x = sizeof(expected) - 2};
  GhosttySelection selection = GHOSTTY_INIT_SIZED(GhosttySelection);
  assert(ghostty_terminal_grid_ref(terminal, first, &selection.start) == GHOSTTY_SUCCESS);
  assert(ghostty_terminal_grid_ref(terminal, last, &selection.end) == GHOSTTY_SUCCESS);
  GhosttyTerminalSelectionFormatOptions options =
      GHOSTTY_INIT_SIZED(GhosttyTerminalSelectionFormatOptions);
  options.emit = GHOSTTY_FORMATTER_FORMAT_PLAIN;
  options.selection = &selection;
  uint8_t *text;
  size_t length;
  assert(ghostty_terminal_selection_format_alloc(terminal, NULL, options, &text, &length) ==
         GHOSTTY_SUCCESS);
  assert(length == sizeof(expected) - 1);
  assert(memcmp(text, expected, length) == 0);
  ghostty_free(NULL, text, length);
}

static bool read_clipboard(void *userdata, GhosttyString mime, GhosttyWriter writer) {
  (void)mime;
  const char *text = userdata;
  return writer.write(writer.userdata, (const uint8_t *)text, strlen(text));
}

struct PtyOutput {
  size_t length;
  uint8_t data[64];
};

static void write_pty(GhosttyTerminal terminal, void *userdata, const uint8_t *data, size_t length) {
  (void)terminal;
  struct PtyOutput *output = userdata;
  assert(length <= sizeof(output->data) - output->length);
  memcpy(output->data + output->length, data, length);
  output->length += length;
}

static void check_paste(GhosttyTerminal terminal) {
  struct PtyOutput output = {0};
  assert(ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_USERDATA, &output) == GHOSTTY_SUCCESS);
  assert(ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_WRITE_PTY, (const void *)write_pty) ==
         GHOSTTY_SUCCESS);
  const GhosttyString mime = {.ptr = (const uint8_t *)"text/plain", .len = 10};
  char text[] = "line one\nline two";
  GhosttyPaste paste = GHOSTTY_INIT_SIZED(GhosttyPaste);
  paste.source = GHOSTTY_PASTE_SOURCE_CLIPBOARD;
  paste.mimes = &mime;
  paste.mimes_len = 1;
  paste.reader = (GhosttyMimeReader){.read = read_clipboard, .userdata = text};
  bool written = false;
  assert(ghostty_terminal_paste(terminal, &paste, &written) == GHOSTTY_SUCCESS);
  assert(written);
  const char expected[] = "\033[200~line one\nline two\033[201~";
  assert(output.length == sizeof(expected) - 1);
  assert(memcmp(output.data, expected, output.length) == 0);
  assert(ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_WRITE_PTY, NULL) == GHOSTTY_SUCCESS);
  assert(ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_USERDATA, NULL) == GHOSTTY_SUCCESS);
}

static bool replay_to_stdout(void *userdata, const uint8_t *data, size_t length) {
  (void)userdata;
  return fwrite(data, 1, length, stdout) == length;
}

int main(int argc, char **argv) {
  const bool emit = argc == 2 && strcmp(argv[1], "--emit-replay") == 0;
  GhosttyTerminal source, restored;
  assert(ghostty_terminal_new(NULL, &source, 80, 24) == GHOSTTY_SUCCESS);
  assert(ghostty_terminal_new(NULL, &restored, 80, 24) == GHOSTTY_SUCCESS);
  const size_t continuation_limit = 4096;
  assert(ghostty_terminal_set(source, GHOSTTY_TERMINAL_OPT_CONTINUATION_MAX_BYTES,
                              &continuation_limit) == GHOSTTY_SUCCESS);
  feed(source, "shell prompt\r\n\033[?1049h\033[Hfull-screen app\033[?2004");

  if (emit) {
    GhosttyWriter stdout_writer = {.write = replay_to_stdout};
    assert(paseo_ghostty_replay(source, stdout_writer) == GHOSTTY_SUCCESS);
    ghostty_terminal_free(restored);
    ghostty_terminal_free(source);
    return fflush(stdout) == 0 ? 0 : 1;
  }

  GhosttyWriter writer = {.write = replay_into, .userdata = restored};
  assert(paseo_ghostty_replay(source, writer) == GHOSTTY_SUCCESS);

  feed(source, "h");
  feed(restored, "h");
  check_text(source, "full-screen app");
  check_text(restored, "full-screen app");
  check_copy(restored);
  check_paste(restored);
  feed(source, "\033[?1049lready");
  feed(restored, "\033[?1049lready");
  check_text(source, "shell prompt\nready");
  check_text(restored, "shell prompt\nready");

  ghostty_terminal_free(restored);
  ghostty_terminal_free(source);
  puts("Ghostty replay restored both screens, cursor position, selection text, and bracketed paste");
  return 0;
}
