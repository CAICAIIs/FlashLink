/**
 * @file globals.h
 * @brief Declarations for globally accessible variables and functions.
 */
#pragma once

#include <atomic>

// local includes
#include "entry_handler.h"
#include "thread_pool.h"

/**
 * @brief A thread pool for processing tasks.
 */
extern thread_pool_util::ThreadPool task_pool;

/**
 * @brief A boolean flag to indicate whether the cursor should be displayed.
 */
extern std::atomic_bool display_cursor;

/**
 * @brief Handles process-wide communication.
 */
namespace mail {
/**
 * @def MAIL(x)
 * @brief Macro for MAIL.
 */
#define MAIL(x) \
  constexpr auto x = std::string_view { \
    #x \
  }

  /**
   * @brief A process-wide communication mechanism.
   */
  extern safe::mail_t man;

  // Global mail
  MAIL(shutdown);  ///< Shutdown.
  MAIL(broadcast_shutdown);  ///< Broadcast shutdown.
  MAIL(video_packets);  ///< Video packets.
  MAIL(audio_packets);  ///< Audio packets.
  MAIL(switch_display);  ///< Switch display.

  // Local mail
  MAIL(touch_port);  ///< Touch port.
  MAIL(idr);  ///< IDR.
  MAIL(invalidate_ref_frames);  ///< Invalidate ref frames.
  MAIL(gamepad_feedback);  ///< Gamepad feedback.
  MAIL(bitrate_request);  ///< Per-session control-to-encoder request.
  MAIL(bitrate_result);  ///< Per-session encoder-to-control reply.
  MAIL(framerate_request);  ///< Per-session frame-rate request.
  MAIL(framerate_result);  ///< Per-session frame-rate acknowledgement.
  MAIL(resolution_request);  ///< Per-session resolution request.
  MAIL(resolution_result);  ///< Per-session resolution acknowledgement.
  MAIL(cursor_request);  ///< Per-session capture cursor request.
  MAIL(cursor_result);  ///< Per-session capture cursor acknowledgement.
  MAIL(hdr);  ///< HDR.
#undef MAIL

}  // namespace mail
