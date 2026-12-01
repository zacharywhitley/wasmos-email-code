//> using scala "3.3"
//> using platform "scala-js"
//> using jsModuleKind "es"

import scala.scalajs.js
import scala.scalajs.js.annotation.*

@js.native
@JSImport("process", "stdin")
object stdin extends js.Object

@js.native
@JSImport("process", "stdout")
object stdout extends js.Object:
    def write(s: String): Unit = js.native

@main def run(): Unit =
    val buf = scala.io.StdIn.readLine() // reads one line only in Node
    // For compatibility with jco environment, buffer reading is different.
    println(s"scala-leg-ran:${buf}")
