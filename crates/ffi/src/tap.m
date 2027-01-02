#import <AVFAudio/AVFAudio.h>

/// Installs `tap` on the output of `node`. Returns why it could not, or nil.
NSString *midterm_install_tap(AVAudioNode *node, AVAudioFrameCount frames, AVAudioNodeTapBlock tap) {
    @try {
        [node installTapOnBus:0 bufferSize:frames format:nil block:tap];
        return nil;
    } @catch (NSException *e) {
        return e.reason ?: e.name;
    }
}
