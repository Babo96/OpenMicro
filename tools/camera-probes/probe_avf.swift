import AVFoundation
import CoreMedia

let s = AVCaptureDevice.DiscoverySession(deviceTypes: [.external, .builtInWideAngleCamera, .continuityCamera, .deskViewCamera], mediaType: .video, position: .unspecified)
for d in s.devices {
    print("=== Device: \(d.localizedName) | model=\(d.modelID) | uniqueID=\(d.uniqueID) | manufacturer=\(d.manufacturer)")
    print("formats: \(d.formats.count)")
    var seen = Set<String>()
    for f in d.formats {
        let dim = CMVideoFormatDescriptionGetDimensions(f.formatDescription)
        let sub = f.formatDescription.mediaSubType.description
        let rates = f.videoSupportedFrameRateRanges.map { String(format: "%.0f-%.0f", $0.minFrameRate, $0.maxFrameRate) }.joined(separator: ",")
        let key = "\(dim.width)x\(dim.height) \(sub) fps=\(rates)"
        if seen.insert(key).inserted { print("  \(key)") }
    }
    print("  -- controls --")
    let em = [("locked",AVCaptureDevice.ExposureMode.locked),("continuousAuto",.continuousAutoExposure),("autoExpose",.autoExpose),("custom",.custom)].filter { d.isExposureModeSupported($0.1) }.map{$0.0}
    let wm = [("locked",AVCaptureDevice.WhiteBalanceMode.locked),("continuousAuto",.continuousAutoWhiteBalance),("auto",.autoWhiteBalance)].filter { d.isWhiteBalanceModeSupported($0.1) }.map{$0.0}
    let fm = [("locked",AVCaptureDevice.FocusMode.locked),("auto",.autoFocus),("continuousAuto",.continuousAutoFocus)].filter { d.isFocusModeSupported($0.1) }.map{$0.0}
    print("  exposure modes=\(em) current=\(d.exposureMode.rawValue) focusPOI=\(d.isFocusPointOfInterestSupported) exposurePOI=\(d.isExposurePointOfInterestSupported)")
    print("  whiteBalance modes=\(wm) current=\(d.whiteBalanceMode.rawValue)")
    print("  focus modes=\(fm) current=\(d.focusMode.rawValue) hasTorch=\(d.hasTorch) hasFlash=\(d.hasFlash) flash=\(d.isFlashAvailable) torch=\(d.isTorchAvailable)")
}
