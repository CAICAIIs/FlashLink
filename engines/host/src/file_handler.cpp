/**
 * @file file_handler.cpp
 * @brief Definitions for file handling functions.
 */

// standard includes
#include <filesystem>
#include <fstream>
#include <boost/property_tree/json_parser.hpp>

// local includes
#include "file_handler.h"
#include "logging.h"

namespace file_handler {
  std::string get_parent_directory(const std::string &path) {
    // remove any trailing path separators
    std::string trimmed_path = path;
    while (!trimmed_path.empty() && trimmed_path.back() == '/') {
      trimmed_path.pop_back();
    }

    return utf8_string(utf8_path(trimmed_path).parent_path());
  }

  bool make_directory(const std::string &path) {
    // first, check if the directory already exists
    if (std::filesystem::exists(utf8_path(path))) {
      return true;
    }

    return std::filesystem::create_directories(utf8_path(path));
  }

  std::string read_file(const char *path) {
    if (!std::filesystem::exists(utf8_path(path))) {
      BOOST_LOG(debug) << "Missing file: " << path;
      return {};
    }

    std::ifstream in(utf8_path(path));
    return std::string {(std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>()};
  }

  int write_file(const char *path, const std::string_view &contents) {
    std::ofstream out(utf8_path(path));

    if (!out.is_open()) {
      return -1;
    }

    out << contents;
    out.close();
    return out ? 0 : -1;
  }

  // The filename overloads in Boost.PropertyTree use narrow CRT file I/O.
  void read_json(const std::string &path, boost::property_tree::ptree &tree) {
    std::ifstream input(utf8_path(path));
    if (!input) {
      throw std::runtime_error("Cannot open " + path);
    }
    boost::property_tree::read_json(input, tree);
  }

  void write_json(const std::string &path, const boost::property_tree::ptree &tree) {
    std::ofstream output(utf8_path(path));
    output.exceptions(std::ios::failbit | std::ios::badbit);
    boost::property_tree::write_json(output, tree);
    output.close();
  }
}  // namespace file_handler
