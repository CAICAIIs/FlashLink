#pragma once

namespace video {
  // Only a backend that failed before publishing video may be replaced in place.
  enum class display_encode_result_e { finished, retry_encoder, failed };

  template<class Encoder, class Encoders, class Compatible, class Run>
  display_encode_result_e try_display_encoders(const Encoder &preferred, const Encoders &encoders,
                                              Compatible compatible, Run run) {
    auto result = run(preferred);
    for (const auto *backend : encoders) {
      if (result != display_encode_result_e::retry_encoder) {
        break;
      }
      if (backend != &preferred && compatible(*backend)) {
        result = run(*backend);
      }
    }
    return result;
  }
} // namespace video
