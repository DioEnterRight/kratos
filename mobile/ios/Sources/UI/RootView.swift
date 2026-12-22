import SwiftUI

struct RootView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        @Bindable var m = model
        TabView(selection: $m.tab) {
            HomeView()
                .tabItem { Label("Home", systemImage: "circle.hexagongrid.fill") }
                .tag(AppTab.home)
            PCView()
                .tabItem { Label("PC", systemImage: "desktopcomputer") }
                .tag(AppTab.pc)
            SettingsView()
                .tabItem { Label("Settings", systemImage: "gearshape.fill") }
                .tag(AppTab.settings)
        }
        .tint(model.settings.accent.color)
        .preferredColorScheme(.dark)
        .overlay(alignment: .top) {
            if model.actions.ringing {
                Button {
                    model.actions.stopRinging()
                } label: {
                    Label("Stop ringing", systemImage: "bell.slash.fill")
                }
                .buttonStyle(PrimaryButtonStyle(accent: model.settings.accent.color))
                .padding(.top, 8)
            }
        }
        .sheet(isPresented: $m.showPair, onDismiss: { model.link.pendingPairing = nil }) {
            PairSheet().tint(model.settings.accent.color)
        }
        .onOpenURL { model.handle(url: $0) }
        .onChange(of: scenePhase) { _, p in model.sceneChanged(p) }
        .task { model.start() }
    }
}
