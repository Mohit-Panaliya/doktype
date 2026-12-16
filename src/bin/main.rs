use doktype::app::App;
use loco_rs::cli;
use migration::Migrator;

fn main() -> loco_rs::Result<()> {
    // Debug builds produce very large axum router futures; the Windows
    // main-thread stack (1 MiB) overflows while assembling routes. Run the
    // runtime on a thread with a production-sized stack instead.
    let handle = std::thread::Builder::new()
        .name("doktype-main".into())
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(8 * 1024 * 1024)
                .build()
                .expect("build tokio runtime")
                .block_on(cli::main::<App, Migrator>())
        })
        .expect("spawn main thread");
    handle.join().expect("main thread panicked")
}
