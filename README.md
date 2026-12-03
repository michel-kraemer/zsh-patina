# zsh-patina [![Actions Status](https://github.com/michel-kraemer/zsh-patina/workflows/CI/badge.svg)](https://github.com/michel-kraemer/zsh-patina/actions) [![MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**$ A blazingly fast Zsh plugin performing syntax highlighting of your command line while you type 🌈**

The plugin spawns a small background daemon written in Rust. The daemon is shared between Zsh sessions and caches the syntax definition and color theme. Typical commands are highlighted in **less than a millisecond**. Extremely long commands only take a few milliseconds.

Internally, the plugin relies on [syntect](https://github.com/trishume/syntect/), which provides **high-quality syntax highlighting** based on [Sublime Text](https://www.sublimetext.com/) syntax definitions. With this, you get a similar experience to editing code in your IDE. The default built-in [theme](#theming) uses the eight ANSI colors and is compatible with all terminal emulators.

Besides normal static highlighting, zsh-patina is able to dynamically detect whether a command you entered is valid and can be executed and if the arguments refer to existing files or directories. By default, **invalid commands are shown in red** and **existing files/directories are underlined**. If you want, you can disable dynamic highlighting in the [configuration](#configuration) or change the styling in a [custom theme](#creating-a-custom-theme).

## Examples

<img src="https://raw.githubusercontent.com/michel-kraemer/zsh-patina/4052ba10fcd79c2c7b1d558bad8037affc8077c0/.github/screenshot.png" alt="Screenshot" />

## Table of contents

* [How to install](#how-to-install)
  * [Homebrew (for macOS)](#homebrew-for-macos)
  * [Cargo (for Rust developers)](#cargo-for-rust-developers)
  * [`.deb` package (for Debian/Ubuntu)](#deb-package-for-debianubuntu)
  * [AUR (for Arch Linux)](#aur-for-arch-linux)
  * [Nixpkgs (for Nix users)](#nixpkgs-for-nix-users)
  * [Scoop (for Windows)](#scoop-for-windows)
  * [Pre-compiled binaries (for everyone)](#pre-compiled-binaries-for-everyone)
  * [Build from source (for the brave ones)](#build-from-source-for-the-brave-ones)
* [Install with a Zsh plugin manager](#install-with-a-zsh-plugin-manager)
  * [Antidote](#antidote)
  * [oh-my-zsh](#oh-my-zsh)
  * [Zinit](#zinit)
* [Configuration](#configuration)
  * [General settings](#general-settings)
  * [Custom precommands](#custom-precommands)
  * [Regular expressions](#regular-expressions)
* [Theming](#theming)
* [Completions (optional)](#completions-optional)
* [Benchmarks](#benchmarks)
* [Troubleshooting](#troubleshooting)
* [How to remove the plugin](#how-to-remove-the-plugin)
* [Contributing](#contributing)
* [License](#license)

## How to install

### Homebrew (for macOS)

1. Install zsh-patina:

   ```shell
   brew install zsh-patina
   ```

2. Activate the plugin at the end of your `.zshrc` file:

   ```shell
   echo "eval \"\$($(brew --prefix)/bin/zsh-patina activate)\"" >> ~/.zshrc
   ```

3. Restart your terminal, or run:

   ```shell
   exec zsh
   ```

### Cargo (for Rust developers)

1. Install zsh-patina:

   ```shell
   cargo install --locked zsh-patina
   ```

2. Activate the plugin at the end of your `.zshrc` file:

   ```shell
   echo 'eval "$(~/.cargo/bin/zsh-patina activate)"' >> ~/.zshrc
   ```

3. Restart your terminal, or run:

   ```shell
   exec zsh
   ```

### `.deb` package (for Debian/Ubuntu)

1. Visit https://github.com/michel-kraemer/zsh-patina/releases/latest and download the appropriate `.deb` package for your system.

2. Install the package. For example:

   ```shell
   sudo dpkg -i zsh-patina_1.12.0_amd64.deb
   ```

3. Activate the plugin at the end of your `.zshrc` file:

   ```shell
   echo 'eval "$(zsh-patina activate)"' >> ~/.zshrc
   ```

4. Restart your terminal, or run:

   ```shell
   exec zsh
   ```

### AUR (for Arch Linux)

1. Install zsh-patina:

    ```shell
    yay -S zsh-patina
    # or
    paru -S zsh-patina
    ```

2. Activate the plugin at the end of your `.zshrc` file:

   ```shell
   echo 'eval "$(zsh-patina activate)"' >> ~/.zshrc
   ```

3. Restart your terminal, or run:

   ```shell
   exec zsh
   ```

### Nixpkgs (for Nix users)

1. Add the executable to your `systemPackages`, making it available in your PATH (optional):

   ```nix
   environment.systemPackages = [ pkgs.zsh-patina ];
   ```

2. Activate the plugin in your `.zshrc` file:

   ```shell
   # If you've added zsh-patina to systemPackages
   eval "$(zsh-patina activate)"

   # Reference the executable direcly
   eval "$(${pkgs.zsh-patina}/bin/zsh-patina activate)"
   ```

3. Restart your terminal, or run:

   ```shell
   exec zsh
   ```

### Scoop (for Windows)

zsh-patina runs on Windows via [MSYS2](https://www.msys2.org/) or [Cygwin](https://cygwin.com/). Both environments provide a Unix-like terminal and allow you to run Zsh. Use the Scoop package manager to install zsh-patina as follows.

1. Install zsh-patina:

   ```shell
   scoop bucket add extras
   scoop install extras/zsh-patina
   ```

   zsh-patina is automatically added to your PATH upon install.

2. Activate the plugin at the end of your `.zshrc` file:

   ```shell
   echo 'eval "$(zsh-patina activate)"' >> ~/.zshrc
   ```

3. Restart your terminal, or run:

   ```shell
   exec zsh
   ```

### Pre-compiled binaries (for everyone)

1. Visit https://github.com/michel-kraemer/zsh-patina/releases/latest and download the appropriate archive for your system. There are binaries for Linux, macOS, and Windows (MSYS2/Cygwin).

2. Extract the archive to an arbitrary directory. For example, if you want to extract it to `~/.zsh-patina`:

   ```shell
   mkdir ~/.zsh-patina
   tar xfz zsh-patina-v1.12.0-aarch64-apple-darwin.tar.gz -C ~/.zsh-patina --strip-components 1
   ```

3. Activate the plugin at the end of your `.zshrc` file:

   ```shell
   echo 'eval "$(~/.zsh-patina/zsh-patina activate)"' >> ~/.zshrc
   ```

4. Restart your terminal, or run:

   ```shell
   exec zsh
   ```

### Build from source (for the brave ones)

**Prerequisites:** To build the plugin, you need to have [Rust](https://rust-lang.org/) 1.89.0 or higher on your system. The easiest way to install Rust is through [rustup](https://rustup.rs/).

1. Clone the repository:

   ```shell
   git clone https://github.com/michel-kraemer/zsh-patina.git ~/.zsh-patina
   ```

2. Build the plugin:

   ```shell
   cd ~/.zsh-patina
   cargo build --release
   ```

3. Activate the plugin at the end of your `.zshrc` file:

   ```shell
   echo 'eval "$(~/.zsh-patina/target/release/zsh-patina activate)"' >> ~/.zshrc
   ```

4. Restart your terminal, or run:

   ```shell
   exec zsh
   ```

## Install with a Zsh plugin manager

### Antidote

1. Install zsh-patina using your favorite package manager or by downloading a pre-compiled binary as [described above](#how-to-install), but ignore the instructions about activating the plugin in your `.zshrc`.

2. Add the following line to your `${ZDOTDIR:-$HOME}/.zsh_plugins.txt` file:

   ```
   michel-kraemer/zsh-patina
   ```

3. Restart your terminal, or run:

   ```shell
   exec zsh
   ```

### oh-my-zsh

1. Install zsh-patina using your favorite package manager or by downloading a pre-compiled binary as [described above](#how-to-install), but ignore the instructions about activating the plugin in your `.zshrc`.

2. Clone this repository into your custom plugins directory:

   ```shell
   git clone --depth=1 https://github.com/michel-kraemer/zsh-patina \
       ${ZSH_CUSTOM:-~/.oh-my-zsh/custom}/plugins/zsh-patina
   ```

3. Add `zsh-patina` to the `plugins` array in your `.zshrc` file:

   ```shell
   plugins=(... zsh-patina)
   ```

4. Restart your terminal, or run:

   ```shell
   exec zsh
   ```

### Zinit

Just add the following two lines to your `.zshrc` file:

```shell
zinit ice as"program" from"gh-r" pick"zsh-patina-*/zsh-patina" atload'eval "$(zsh-patina activate)" && eval "$(zsh-patina completion)"'
zinit light michel-kraemer/zsh-patina
```

## Configuration

### General settings

zsh-patina can be configured through an optional configuration file at the following locations (in order of precedence):

* `$ZSH_PATINA_CONFIG_PATH` (if set)
* `$XDG_CONFIG_HOME/zsh-patina/config.toml` (if `$XDG_CONFIG_HOME` is set)
* `~/.config/zsh-patina/config.toml`

If the file doesn't exist at either location, the plugin uses the default settings shown below.

**Example configuration:**

```toml
[highlighting]
# Either the name of a built-in theme (e.g. `"simple"`, `"patina"`) or a string
# in the form `"file:/path/mytheme.toml"` pointing to a custom theme toml file.
theme = "patina"

# Enable or disable dynamic highlighting. Can be `true` or `false` ...
dynamic = true

# ... or a table with the keys `callables` and `paths`.
# dynamic = { callables = true, paths = "complete" }
#
# Valid values for `paths` are:
# "none"     - disable dynamic highlighting for paths
# "partial"  - dynamically highlight paths even if only a prefix has been
#              entered
# "complete" - dynamically highlight paths only if they have been entered
#              completely (default)

# Highlight AUTO_CD targets as `"command"` (default) or `"directory"`. This
# only changes their appearance. Actual commands still take precedence.
autocd_style = "command"

# For performance reasons, highlighting is disabled for very long lines. This
# option specifies the maximum length of a line (in bytes) up to which
# highlighting is applied.
max_line_length = 20000

# The maximum time (in milliseconds) to spend on highlighting a command. If
# highlighting takes longer, it will be aborted and the command will be
# partially highlighted.
#
# Note that the timeout only applies to multi-line commands. Highlighting cannot
# be aborted in the middle of a line. If you often deal with long lines that
# take longer to highlight than the timeout, consider reducing `max_line_length`.
timeout_ms = 500
```

**Important:** After changing the configuration, restart the daemon with:

```shell
zsh-patina restart
```

### Custom precommands

zsh-patina knows about common precommands such as `sudo`, `env`, `nohup`, and `nice` out of the box. A *precommand* is a command that prefixes another command or a list of arguments, causing zsh-patina to highlight what follows accordingly.

You can add support for additional precommands by adding `[[highlighting.precommands]]` entries to your configuration file:

```toml
[[highlighting.precommands]]
name = "mywrapper"

# Controls how the word following the precommand's options is highlighted.
#
# "default"   - the next word is treated as a callable -- a command, alias,
#               function, or builtin -- and highlighting continues from there.
#               Use this for precommands like `sudo` or `env` that prefix
#               another command.
#
# "arguments" - the remaining words are treated as plain arguments rather than a
#               callable. Use this for precommands like `sudoedit` that take
#               file names.
mode = "default"

# The list of options the precommand supports and that should be treated in
# separately (because they require arguments, for example). Note that by
# default, zsh-patina highlights *any* short or long option of a precommand,
# whether it is configured here or not.
options = [
    # `short` is the short flag without the leading dash (e.g. "u" for -u).
    # `long` is the long flag without leading dashes (e.g. "user" for --user).
    # `arg` controls whether the option takes an argument:
    #     "required" (default) — the option must be followed by an argument
    #     "optional"           — the option may be followed by an argument
    #     "none"               — the option takes no argument
    # `switch_to_mode` (optional): if set to "arguments", the remaining words
    #     after this option are treated as plain arguments. Useful for options
    #     like sudo's -e/--edit, which causes it to behave like sudoedit.
    { short = "u", long = "user", arg = "required" },
    { short = "n", arg = "none" },
    { short = "e", long = "edit", arg = "none", switch_to_mode = "arguments" },
]
```

### Regular expressions

Apart from specifying your own colors in a custom [theme](#creating-a-custom-theme), you can use regular expressions to modify zsh-patina's highlighting. This is useful if you want to emphasize specific commands such as `rm -rf` or individual parameters like passwords or other sensitive information.

Use regular expressions by adding `[[highlighting.regex]]` entries to your configuration file:

```toml
[[highlighting.regex]]
# Highlight "rm -rf" or "rm -fr" in bold red letters
pattern = '\brm\s+-(rf|fr)\b'
foreground = "red"
bold = true
```

Use single quotes (TOML literal strings), so that backslashes don't have to be escaped.

A `[[highlighting.regex]]` entry supports the same attributes as [styles](#styles) in a theme, namely `foreground`, `background`, `bold`, and `underline`.

You can also set a `base_scope` from which to inherit styling:

```toml
[[highlighting.regex]]
# Make every number word look like a single-quoted string but change its
# background color to yellow
pattern = '\b[0-9]+\b'
base_scope = "string.quoted.single.shell"
background = "yellow"
```

The attributes are *mixed into* the style resolved from `base_scope`: Every attribute you specify overwrites the `base_scope`'s attribute with the same name, and every attribute you leave out stays unchanged. Use `bold = false` or `underline = false` to switch an attribute off.

The `base_scope` must be a fully qualified scope name. Get a list of possible values by executing `zsh-patina list-scopes`. If you have created a [custom theme](#creating-a-custom-theme), you can even invent your own scope name and reference it in your theme.

#### Capture groups

If you only want to highlight specific parts of a command line, use capture groups like in the following example:

```toml
[[highlighting.regex]]
# Highlight only the domain name of an HTTP(S) URL
pattern = 'https?://([-a-zA-Z0-9@:%._+~#=]+)'
captures.1 = { foreground = "white", background = "red", bold = true }
```

Capture groups are numbered from 0 to n, while 0 represents the whole match. You can also use named capture groups:

```toml
[[highlighting.regex]]
# Highlight only the domain name of an HTTP(S) URL
pattern = 'https?://(?P<domain>[-a-zA-Z0-9@:%._+~#=]+)'
captures.domain = { foreground = "white", background = "red", bold = true }
```

#### Ordering

Suppose you have the following two regular expressions specified at the same time in your configuration file:

```toml
[[highlighting.regex]]
# Highlight the host in an SSH destination
pattern = '[-a-zA-Z0-9._]+@([-a-zA-Z0-9.-]+)(?::[0-9]*)?'
captures.1 = { foreground = "white", background = "red", bold = true }

[[highlighting.regex]]
# Make an SSH destination look like a double-quoted string, but underline it
# and assign a different color to the host
pattern = '(?P<user>[-a-zA-Z0-9._]+)@(?P<host>[-a-zA-Z0-9.-]+)(?::(?P<port>[0-9]*))?'
base_scope = "string.quoted.double.shell"
underline = true
captures.host = { foreground = "#0000ff" }
```

In this case, the second regular expression will inherit the red background and bold highlighting on the host from the first one, but overwrite the host's foreground color with `#0000ff`. The base scope and underline apply to the whole SSH destination.

Later regular expressions have precedence over earlier ones in your configuration file.

Similarly, inner capture groups have precedence over their parents. The following example matches strings such as `docker pull ubuntu:latest`. Here, the `image` capture group highlights `ubuntu:latest` in white and bold. The nested `tag` capture group, which matches only the `latest` substring, inherits the bold styling from its parent while replacing its foreground color with yellow.

```toml
[[highlighting.regex]]
# Highlight a Docker image reference, but give its tag a different foreground
pattern = 'docker\s+pull\s+(?P<image>[a-zA-Z0-9._/-]+:?(?P<tag>[a-zA-Z0-9._-]*))'
captures.image = { foreground = "white", bold = true }
captures.tag = { foreground = "yellow" }
```

## Theming

zsh-patina supports custom syntax highlighting themes. You can choose from one of the built-in themes or create your own.

Note that after changing the `theme` setting or editing your custom theme file, as described [above](#configuration), you need to restart the daemon so the new colors are applied.

### Built-in themes

Set the `theme` option in your [configuration file](#configuration):

```toml
[highlighting]
theme = "patina"
```

If you want a quick preview of all available themes with highlighted example commands, just run:

```shell
zsh-patina list-themes
```

The following built-in themes are available:

| Theme | Description |
|-------|-------------|
| `patina` | The **default** theme with a balanced color palette. |
| `catppuccin-frappe` | A soothing dark theme with muted tones. Based on [Catppuccin Frappé](https://catppuccin.com/palette#flavor-frappe). |
| `catppuccin-latte` | A soothing light theme with pastel tones. Based on [Catppuccin Latte](https://catppuccin.com/palette#flavor-latte). |
| `catppuccin-macchiato` | A soothing dark theme with vibrant tones. Based on [Catppuccin Macchiato](https://catppuccin.com/palette#flavor-macchiato). |
| `catppuccin-mocha` | A soothing warm-toned dark theme. Based on [Catppuccin Mocha](https://catppuccin.com/palette#flavor-mocha). |
| `classic` | ANSI color theme inspired by [fast-syntax-highlighting's default theme](https://github.com/zdharma-continuum/fast-syntax-highlighting/blob/master/themes/default.ini).
| `kanagawa` | Inspired by the colors of the famous painting by Katsushika Hokusai. Based on [kanagawa.nvim](https://github.com/rebelot/kanagawa.nvim). |
| `lavender` | A variant with magenta/lavender tones. |
| `nord` | An arctic, north-bluish color palette. Based on [Nord](https://www.nordtheme.com/). |
| `simple` | A minimal theme with fewer colors. |
| `solarized` | Precision colors for machines and people. Originally by [Ethan Schoonover](https://ethanschoonover.com/solarized/).
| `tokyonight` | Celebrates the lights of downtown Tokyo at night. Originally by [enkia](https://github.com/tokyo-night/tokyo-night-vscode-theme). |

To load a custom theme from a file, use the `file:` prefix:

```toml
[highlighting]
theme = "file:/path/to/mytheme.toml"
```

The path must be absolute. It can start with a tilde `~` (for your home directory), and you can use environment variables such as `$HOME` or `$XDG_CONFIG_HOME`.

### Creating a custom theme

A theme is a [TOML](https://toml.io/) file that maps **scopes** to **styles**. Each key is a scope name (note the quotation marks!) and each value is either a string denoting a foreground [color](#colors) or a [style](#styles). For example:

```toml
# comments
"comment" = "#a0a0a0"

# strings
"string" = "green"

# escape characters
"constant.character.escape" = "yellow"

# environment variables
"variable.other" = "yellow"
"punctuation.definition.variable" = "yellow"

# commands
"variable.function" = "cyan"

# keywords
"keyword" = { foreground = "blue", background = "red" }
```

### Colors

Colors can be specified as:

- One of the eight **ANSI colors**: `black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `white`
- A **hex color** in the format `#RRGGBB` (e.g. `"#a0a0a0"`) or `#RGB` (e.g. `"#f00"`)
- An integer in the range `0-255` specifying an **8-bit ANSI color code**.

ANSI color names use your terminal's color scheme, so the actual appearance depends on your terminal configuration. Hex colors are displayed as true colors (24-bit) if your terminal supports them.

### Styles

A style is a struct with a foreground color and a background color (both are optional). In addition, you can specify if text should be shown in bold or underlined.

For example:

```toml
"keyword" = { foreground = "blue", underline = true }
"variable.function" = { foreground = "cyan", background = "red", bold = true }
```

Or in TOML's table syntax:

```toml
["keyword"]
foreground = "blue"
underline = true

["variable.function"]
foreground = "cyan"
background = "red"
bold = true
```

More specific scope entries completely replace less specific ones. No attributes are inherited or merged. For example, if you use:

```toml
"variable" = { foreground = "blue", underline = true }
"variable.parameter" = { foreground = "magenta" }
```

Then `variable.parameter` will be magenta but not underlined. In consequence, setting the scope to an empty style `{}` will reset the highlighting to your terminal's defaults.

Note that as of Zsh 5.9, it's unfortunately not possible to show text on the command line in italics as the ZLE (Zsh Line Editor) only supports [bold and underlined](https://zsh.sourceforge.io/Doc/Release/Zsh-Line-Editor.html#Character-Highlighting).

### Scopes

Scopes follow the [Sublime Text scope naming convention](https://www.sublimetext.com/docs/scope_naming.html). A scope like `keyword` matches all keyword-related tokens (e.g. `keyword.control.for.shell`, `keyword.operator`). More specific scopes take precedence over general ones.

To list all available scopes, run:

```shell
zsh-patina list-scopes
```

You can also use the `tokenize` subcommand to inspect which scopes are assigned to parts of a command:

```shell
echo 'for i in 1 2 3; do echo $i; done' | zsh-patina tokenize
```

### Dynamic scopes

zsh-patina dynamically highlights commands, files, and directories based on whether they exist and are accessible. The styles used for this can be controlled with the following scopes:

```toml
# General scope for everything this is callable
"dynamic.callable" = "cyan"

# This style will be applied to aliases, commands, etc. that are not executable
"dynamic.callable.missing" = "red"

# This style will be applied to existing files/directories
"dynamic.path" = { underline = true }

# Optional fine-grained scopes for each individual callable
"dynamic.callable.alias" = "cyan"
"dynamic.callable.builtin" = "cyan"
"dynamic.callable.command" = "cyan"
"dynamic.callable.function" = "cyan"

# Optional fine-grained scopes for files/directories, depending on whether
# partial highlighting is enabled in the configuration or not
"dynamic.path.file.complete" = { underline = true }
"dynamic.path.file.partial" = { underline = true }
"dynamic.path.directory.complete" = { underline = true }
"dynamic.path.directory.partial" = { underline = true }
```

The styles of the dynamic scopes are *mixed into* the normal styles as follows: Every attribute of the dynamic style you specify overwrites the normal style's attribute with the same name, and every attribute you leave out stays unchanged. Use `bold = false` or `underline = false` to switch an attribute off.

For example, if `variable.function.shell` (the normal style for callables if dynamic highlighting is disabled) specifies that a callable should be highlighted in blue, and `dynamic.callable.command.shell` specifies `underline = true`, then any command that exists and can be executed will be highlighted in blue *and* underlined.

On the other hand, if `variable.function.shell` specifies that a callable should be underlined and highlighted in blue, and `dynamic.callable.command.shell` specifies `foreground = "red"` and `underline = false`, then executable commands will be highlighted in *red* and *not* underlined.

### Extending another theme

If you want your custom theme to extend an existing one (either a built-in theme or another custom file), you can use the `extends` property in the `metadata` table. Please note that due to the way TOML files are structured, the metadata table must be placed the end of the file. For example:

```toml
# Override just the scopes you want to change:
"comment" = "red"

[metadata]
# extend the built-in nord theme
extends = "nord"

# ... or extend another custom theme
# extends = "file:/path/to/another/theme.toml"
```

## Completions (optional)

> Shell completions are installed automatically by the [`.deb` package](#deb-package-for-debianubuntu), by [Homebrew](#homebrew-for-macos), and by the [AUR package](#aur-for-arch-linux). If you installed zsh-patina with a [Zsh plugin manager](#install-with-a-zsh-plugin-manager), completions are also activated automatically.

If you like, you can generate shell completions for zsh-patina with the following command:

```shell
zsh-patina completion
```

The command prints out a Zsh script that should be sourced as follows:

```shell
eval "$(/path/to/zsh-patina completion)"
```

Alternatively, you can permanently install the script to your site-functions directory:

```shell
zsh-patina completion > /usr/local/share/zsh/site-functions/_zsh-patina
```

## Benchmarks

Here are the results from benchmarks I ran to compare the performance of zsh-patina with that of [zsh-syntax-highlighting](https://github.com/zsh-users/zsh-syntax-highlighting) and [fast-syntax-highlighting](https://github.com/zdharma-continuum/fast-syntax-highlighting). The benchmarks were executed with [zsh-bench](https://github.com/romkatv/zsh-bench).

&nbsp; | zsh-patina | zsh-syntax-highlighting | fast-syntax-highlighting
-|-|-|-
first_prompt_lag_ms | **7.757** | 9.953 | 11.586
first_command_lag_ms | **8.556** | 14.728 | 12.688
command_lag_ms |  **0.036** | 0.229 | 0.051
input_lag_ms | **1.041** | 5.265 | 2.161
exit_time_ms | **9.809** | 10.876 | 14.755

Fastest times are displayed in **bold**.

**Setup:** I ran the benchmarks with a clean Zsh configuration. The only thing that was included in the `.zshrc` file was `compinit -C` and the code required to initialize the individual plugins. I ran all benchmarks 5 times to make sure the numbers are consistent. I have copied the results from the fastest run for each plugin here. The benchmarks were executed on an AMD Ryzen 9 9900X 12-Core Processor with a Samsung SSD 990 PRO, 64 GB RAM, and Ubuntu 24.04 LTS.

**Disclaimer:** Benchmarks are hard and the numbers may be different on other systems, so take these results with a grain of salt. You may want to run zsh-bench on your own system and with your own setup.

## Troubleshooting

If the plugin doesn't work as expected, please first check if you've followed the [install instructions](#how-to-install) correctly. We generally recommend activating the plugin at the end of your `.zshrc` file (after all other instructions).

You may also run zsh-patina's self-check:

```shell
zsh-patina check
```

If the self-check doesn't find any errors, it will print `Everything is OK`. Otherwise, you will get hints about what might be wrong.

### Highlighting from another plugin is missing

To start with, zsh-patina preserves the highlighting regions added by other plugins. When regions overlap, Zsh combines their styles, but a later region's foreground or background color overrides an earlier one's. If zsh-patina obscures another plugin's color in such an overlap, activate zsh-patina **before** that plugin, keeping in mind that they all will run in the order they hooked themselves into the ZLE.

### Plugin has no effect on startup, but works after manual `source`

This can happen in minimal environments (e.g. Docker containers or some Linux distributions) where ZLE (Zsh Line Editor) is not fully initialized when the `.zshrc` file is loaded. Make sure your `.zshrc` file calls `compinit` or `bindkey` before the `eval` line:

```zsh
autoload -Uz compinit && compinit
eval "$(zsh-patina activate)"
```

### None of the above

If none of the above has helped, and you cannot solve the issue yourself, please [open an issue](https://github.com/michel-kraemer/zsh-patina/issues).

## How to remove the plugin

In the unlikely case you don't like zsh-patina ☹️, you can remove it as follows:

1. Remove the `eval "$(~/.zsh-patina/zsh-patina activate)"` line from your `.zshrc`.
2. Restart the terminal
3. Stop the daemon:

   ```shell
   ~/.zsh-patina/zsh-patina stop
   ```

4. Delete the directory where `zsh-patina` is installed:

   ```shell
   rm -rf ~/.zsh-patina
   ```

5. If you have created a [configuration](#configuration) file, you may also want to delete the configuration directory:

   ```shell
   rm -rf "$XDG_CONFIG_HOME/zsh-patina/"
   # or
   rm -rf ~/.config/zsh-patina/
   ```

> Note that these instructions assume you've installed the plugin in `~/.zsh-patina`.

## Contributing

I mostly built the plugin for myself because I wasn't satisfied with existing solutions (in terms of accuracy and performance). zsh-patina does one job, and it does it well IMHO.

If you like the plugin as much as I do and want to add a feature or found a bug, feel free to contribute. **Issue reports and pull requests are more than welcome!**

Please read the [CONTRIBUTING](CONTRIBUTING.md) guide before submitting an issue or opening a pull request.

## License

zsh-patina is released under the **MIT license**. See the [LICENSE](LICENSE) file for more information.
