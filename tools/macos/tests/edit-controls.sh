#!/bin/bash
# Game-free check of the View menu's "Edit Controls…" (apps/baremetal/src/launcher_settings.m): it opens a plain
# file, in TextEdit, or nothing. Run: /bin/bash tools/macos/tests/edit-controls.sh
# What macOS would open is only written down: no program is started, no window is shown, the clipboard is not touched.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
dir=$(mktemp -d "${TMPDIR:-/tmp}/edit-controls.XXXXXX")
trap 'rm -rf "$dir"' EXIT
cat > "$dir/test.m" <<'OBJC'
#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#import <string.h>
#import <sys/stat.h>

// What the game's side answers.
static const char *controls;
static int locked;
size_t bm_controls_file(unsigned char *out, size_t length) {
    size_t wanted = controls == NULL ? 0 : strlen(controls);
    if (wanted > length) return 0;
    memcpy(out, controls ?: "", wanted);
    return wanted;
}
int bm_program_locked(void) { return locked; }
int bm_button_hints_get(void) { return -1; }
void bm_button_hints_set(int choice) { (void)choice; }

// What macOS answers, and what it was asked to do.
static NSURL *editor;
static NSWindow *gameWindow;
static NSPasteboard *clipboard;
static NSMutableArray<NSString *> *done;

static void stand(Class class, NSString *method, id block) {
    Method found = class_getInstanceMethod(class, NSSelectorFromString(method));
    if (found == NULL) { fprintf(stderr, "no method %s\n", method.UTF8String); exit(2); }
    method_setImplementation(found, imp_implementationWithBlock(block));
}

static int failures;
static void expect(NSString *what, BOOL usable, NSArray<NSString *> *wanted) {
    id settings = [NSClassFromString(@"LauncherSettings") new];
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:@"" action:NSSelectorFromString(@"editControls:") keyEquivalent:@""];
    done = [NSMutableArray array];
    BOOL enabled = [settings validateMenuItem:item];
    [NSApp sendAction:item.action to:settings from:item];
    if (enabled == usable && [done isEqualToArray:wanted]) return;
    failures++;
    fprintf(stderr, "FAIL: %s: usable %d, done %s\n", what.UTF8String, enabled, done.description.UTF8String);
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 2) return 2;
        [NSApplication sharedApplication];
        NSString *folder = @(argv[1]);
        gameWindow = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 10, 10) styleMask:NSWindowStyleMaskBorderless
                                                   backing:NSBackingStoreBuffered defer:YES];
        clipboard = [NSPasteboard pasteboardWithUniqueName];
        stand(object_getClass(NSPasteboard.class), @"generalPasteboard", ^NSPasteboard *(id class) { (void)class; return clipboard; });
        stand(NSWorkspace.class, @"URLForApplicationWithBundleIdentifier:", ^NSURL *(id workspace, NSString *name) {
            (void)workspace;
            return [name isEqualToString:@"com.apple.TextEdit"] ? editor : [NSURL fileURLWithPath:@"/other.app"];
        });
        stand(NSWorkspace.class, @"openURLs:withApplicationAtURL:configuration:completionHandler:",
              ^(id workspace, NSArray<NSURL *> *files, NSURL *application, id configuration, id after) {
            (void)workspace; (void)configuration; (void)after;
            [done addObject:[NSString stringWithFormat:@"%@ with %@", files.firstObject.lastPathComponent, application.path]];
        });
        stand(NSWorkspace.class, @"openURL:", ^BOOL(id workspace, NSURL *file) {
            (void)workspace;
            [done addObject:[NSString stringWithFormat:@"%@ with anything", file.lastPathComponent]];
            return YES;
        });
        stand(NSApplication.class, @"mainWindow", ^NSWindow *(id application) { (void)application; return gameWindow; });
        stand(NSAlert.class, @"beginSheetModalForWindow:completionHandler:", ^(NSAlert *alert, NSWindow *window, id after) {
            (void)after;
            NSString *text = ((NSTextField *)alert.accessoryView).stringValue;
            [done addObject:[NSString stringWithFormat:@"told %@%@", text.lastPathComponent, window == gameWindow ? @"" : @" nowhere"]];
        });

        NSString *(^at)(NSString *) = ^(NSString *name) { return [folder stringByAppendingPathComponent:name]; };
        [@"layout = pc\n" writeToFile:at(@"controls.txt") atomically:NO encoding:NSUTF8StringEncoding error:nil];
        [@"echo no\n" writeToFile:at(@"run.command") atomically:NO encoding:NSUTF8StringEncoding error:nil];
        chmod(at(@"run.command").fileSystemRepresentation, 0755);
        mkdir(at(@"Some.app").fileSystemRepresentation, 0755);
        mkfifo(at(@"pipe").fileSystemRepresentation, 0644);
        symlink("controls.txt", at(@"link").fileSystemRepresentation);
        symlink("nowhere", at(@"broken").fileSystemRepresentation);

        NSString *file = at(@"controls.txt"), *command = at(@"run.command");
        NSURL *textEdit = [NSURL fileURLWithPath:@"/TextEdit.app"];
        editor = textEdit;
        expect(@"no controls file is set", NO, @[]);
        controls = file.fileSystemRepresentation;
        expect(@"a file", YES, @[@"controls.txt with /TextEdit.app"]);
        controls = at(@"link").fileSystemRepresentation;
        expect(@"a link to it", YES, @[@"link with /TextEdit.app"]);
        // Shown as text, not run.
        controls = command.fileSystemRepresentation;
        expect(@"a script", YES, @[@"run.command with /TextEdit.app"]);
        for (NSString *name in @[@"Some.app", @"pipe", @"broken", @"nothing"]) {
            controls = at(name).fileSystemRepresentation;
            expect(name, NO, @[]);
        }
        controls = "/dev/null";
        expect(@"a device", NO, @[]);

        editor = nil;
        for (NSString *path in @[file, command]) {
            controls = path.fileSystemRepresentation;
            expect([@"without TextEdit: " stringByAppendingString:path.lastPathComponent], YES, @[]);
        }

        editor = textEdit;
        locked = 1;
        controls = file.fileSystemRepresentation;
        expect(@"with the program locked", YES, @[@"told controls.txt"]);
        if (![[clipboard stringForType:NSPasteboardTypeString] isEqualToString:file]) {
            failures++;
            fprintf(stderr, "FAIL: the path is not on the clipboard\n");
        }
        [clipboard releaseGlobally];
        if (failures == 0) puts("edit-controls: ok");
        return failures != 0;
    }
}
OBJC
mkdir "$dir/files"
xcrun clang -Wall -Wextra -Werror -fobjc-arc -DBAREMETAL_EMBEDDED_SETTINGS -framework AppKit -framework ImageIO \
  -framework GameController -framework UniformTypeIdentifiers \
  "$here/../../../apps/baremetal/src/launcher_settings.m" "$dir/test.m" -o "$dir/test"
"$dir/test" "$dir/files"
