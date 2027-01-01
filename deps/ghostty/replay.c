#include "replay.h"

static GhosttyResult format_screen(GhosttyTerminal terminal, GhosttyWriter writer, bool modes) {
  GhosttyFormatterTerminalOptions options = GHOSTTY_INIT_SIZED(GhosttyFormatterTerminalOptions);
  options.emit = GHOSTTY_FORMATTER_FORMAT_VT;
  options.extra = GHOSTTY_INIT_SIZED(GhosttyFormatterTerminalExtra);
  options.extra.modes = modes;
  options.extra.screen = GHOSTTY_INIT_SIZED(GhosttyFormatterScreenExtra);
  options.extra.screen.cursor = true;
  options.extra.screen.style = true;
  options.extra.screen.hyperlink = true;
  options.extra.screen.charsets = true;

  GhosttyFormatter formatter;
  GhosttyResult result = ghostty_formatter_terminal_new(NULL, &formatter, terminal, options);
  if (result != GHOSTTY_SUCCESS) return result;
  result = ghostty_formatter_format(formatter, writer);
  ghostty_formatter_free(formatter);
  return result;
}

static GhosttyResult format_primary(GhosttyTerminal terminal, GhosttyWriter writer) {
  uint8_t *snapshot;
  size_t length;
  GhosttyResult result = ghostty_snapshot_encode_alloc(terminal, NULL, &snapshot, &length);
  if (result != GHOSTTY_SUCCESS) return result;

  GhosttySnapshotDecoder decoder;
  result = ghostty_snapshot_decoder_new_buf(NULL, &decoder, snapshot, length);
  if (result == GHOSTTY_SUCCESS) {
    GhosttyTerminal copy;
    result = ghostty_snapshot_decoder_decode(decoder, &copy);
    if (result == GHOSTTY_SUCCESS) {
      // Cancel partial escapes on the copy before restoring the primary screen.
      static const uint8_t leave_alt[] = "\030\033[?1049l";
      ghostty_terminal_vt_write(copy, leave_alt, sizeof(leave_alt) - 1);
      result = format_screen(copy, writer, false);
      ghostty_terminal_free(copy);
    }
    ghostty_snapshot_decoder_free(decoder);
  }
  ghostty_free(NULL, snapshot, length);
  return result;
}

GhosttyResult paseo_ghostty_replay(GhosttyTerminal terminal, GhosttyWriter writer) {
  GhosttyTerminalScreen screen;
  GhosttyResult result = ghostty_terminal_get(terminal, GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN, &screen);
  if (result != GHOSTTY_SUCCESS) return result;
  if (screen == GHOSTTY_TERMINAL_SCREEN_ALTERNATE) {
    result = format_primary(terminal, writer);
    if (result != GHOSTTY_SUCCESS) return result;
  }

  result = format_screen(terminal, writer, true);
  if (result != GHOSTTY_SUCCESS) return result;
  return ghostty_terminal_continuation_write(terminal, writer);
}
