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
        .sheet(isPresented: $m.showPair) { PairSheet() }
        .onOpenURL { model.handle(url: $0) }
        .onChange(of: scenePhase) { _, p in if p == .active { model.sceneBecameActive() } }
        .task { model.start() }
    }
}

/// Small shared pieces.
struct Card<Content: View>: View {
    @ViewBuilder var content: Content
    var body: some View {
        content
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.white.opacity(0.06), in: RoundedRectangle(cornerRadius: 20, style: .continuous))
    }
}
