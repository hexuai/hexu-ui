#ifndef PASEO_GHOSTTY_REPLAY_H
#define PASEO_GHOSTTY_REPLAY_H

#include <ghostty/vt.h>

/**
 * Write a VT replay for a fresh terminal with matching dimensions.
 * Enable continuation tracking before feeding input. Discard partial output on failure.
 */
GhosttyResult paseo_ghostty_replay(GhosttyTerminal terminal, GhosttyWriter writer);

#endif
